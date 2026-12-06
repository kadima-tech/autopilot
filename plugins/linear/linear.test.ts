import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../../apps/plugin-host/src/db";
import {
  claimLinearTask,
  createLinearClient,
  linearStateForStatus,
  parseLinearConfig,
  statusForLinearState,
  syncLinearIntegration,
  type FetchLike,
  linearImageRequest,
} from "./linear";
import { mergeIntegrationConfig, redactConfig } from "../../apps/plugin-host/src/domain/project-integrations";
import { openMemoryDb } from "../../apps/plugin-host/src/db/testing";

/* ------------------------------------------------------------------ */
/* A tiny in-memory Linear                                                    */
/* ------------------------------------------------------------------ */

interface FakeNode {
  id: string;
  identifier: string;
  number: number;
  title: string;
  description: string | null;
  url: string;
  updatedAt: string;
  priority: number | null;
  state: { id: string; name: string; type: string } | null;
  assignee: { id: string; name: string; email: string | null } | null;
  team: { id: string; key: string; name: string };
}

function issueNode(overrides: Partial<FakeNode> = {}): FakeNode {
  return {
    id: "issue_1",
    identifier: "ENG-1",
    number: 1,
    title: "Ship onboarding",
    description: "Make the first run obvious.",
    url: "https://linear.app/acme/issue/ENG-1",
    updatedAt: "2026-01-01T10:00:00.000Z",
    priority: 1,
    state: { id: "state_todo", name: "Todo", type: "unstarted" },
    assignee: null,
    team: { id: "team_1", key: "ENG", name: "Engineering" },
    ...overrides,
  };
}

function fakeLinear(initial: { issues: FakeNode[]; states?: FakeNode["state"][] }) {
  const remote = {
    issues: initial.issues.map((issue) => ({ ...issue })),
    states: (initial.states ?? [
      { id: "state_backlog", name: "Backlog", type: "backlog" },
      { id: "state_todo", name: "Todo", type: "unstarted" },
      { id: "state_started", name: "In Progress", type: "started" },
      { id: "state_review", name: "In Review", type: "started" },
      { id: "state_done", name: "Done", type: "completed" },
    ]) as Array<{ id: string; name: string; type: string }>,
    updates: [] as Array<{ id: string; input: Record<string, unknown> }>,
    creates: [] as Array<Record<string, unknown>>,
    viewer: { id: "user_me", name: "Autopilot", email: "bot@example.test" },
    users: new Map<string, { id: string; name: string; email: string | null }>([
      ["user_me", { id: "user_me", name: "Autopilot", email: "bot@example.test" }],
      ["user_other", { id: "user_other", name: "Someone Else", email: "other@example.test" }],
    ]),
  };

  const fetchImpl: FetchLike = async (_url, init) => {
    const body = JSON.parse(init?.body ?? "{}") as { query?: string; variables?: any };
    const query = body.query ?? "";
    const variables = body.variables ?? {};
    const ok = (data: unknown) => ({ ok: true, status: 200, json: async () => ({ data }) });

    if (query.includes("TeamStates")) {
      return ok({ team: { id: "team_1", states: { nodes: remote.states } } });
    }
    if (query.includes("TeamIssues")) {
      // Honor Linear's cursor pagination instead of always returning the whole
      // team, so a test can prove the client keeps asking for later pages.
      const first = Math.max(1, Number(variables.first ?? 100));
      const offset = variables.after == null ? 0 : Number(variables.after);
      const start = Number.isFinite(offset) ? Math.max(0, offset) : 0;
      const nodes = remote.issues.slice(start, start + first);
      const next = start + nodes.length;
      const hasNextPage = next < remote.issues.length;
      return ok({
        issues: {
          nodes,
          pageInfo: { hasNextPage, endCursor: hasNextPage ? String(next) : null },
        },
      });
    }
    if (query.includes("Viewer")) return ok({ viewer: remote.viewer });
    if (query.includes("query User")) {
      const user = remote.users.get(String(variables.id)) ?? null;
      return ok({ user });
    }
    if (query.includes("IssueUpdate")) {
      const id = String(variables.id);
      const input = variables.input as Record<string, unknown>;
      remote.updates.push({ id, input });
      const issue = remote.issues.find((item) => item.id === id);
      if (!issue) return ok({ issueUpdate: { success: false, issue: null } });
      if (typeof input.title === "string") issue.title = input.title;
      if (typeof input.description === "string" || input.description === null) {
        issue.description = input.description == null ? null : String(input.description);
      }
      if (typeof input.stateId === "string") {
        issue.state = remote.states.find((state) => state.id === input.stateId) ?? issue.state;
      }
      if (input.assigneeId === null) issue.assignee = null;
      else if (typeof input.assigneeId === "string") {
        issue.assignee = remote.users.get(input.assigneeId) ?? null;
      }
      issue.updatedAt = "2026-01-02T10:00:00.000Z";
      return ok({ issueUpdate: { success: true, issue } });
    }
    if (query.includes("IssueCreate")) {
      const input = variables.input as Record<string, unknown>;
      remote.creates.push(input);
      const created = issueNode({
        id: `issue_${remote.issues.length + 1}`,
        identifier: `ENG-${remote.issues.length + 1}`,
        number: remote.issues.length + 1,
        title: String(input.title ?? ""),
        description: input.description == null ? null : String(input.description),
        state:
          remote.states.find((state) => state.id === input.stateId) ??
          { id: "state_backlog", name: "Backlog", type: "backlog" },
      });
      remote.issues.push(created);
      return ok({ issueCreate: { success: true, issue: created } });
    }
    throw new Error(`Unexpected Linear query: ${query.slice(0, 80)}`);
  };

  return { remote, fetchImpl };
}

/* ------------------------------------------------------------------ */
/* Test database                                                             */
/* ------------------------------------------------------------------ */

async function seedIntegration(db: Db, config: Record<string, unknown> = {}) {
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int_1','proj_1','linear','Linear',$1::jsonb)`,
    [JSON.stringify({ apiKey: "lin_api_test", teamId: "team_1", ...config })],
  );
}

async function projectTask(db: Db, id: string) {
  return db.one<Record<string, any>>(`select * from project_tasks where id = $1`, [id]);
}

/* ------------------------------------------------------------------ */
/* Pure mappings                                                             */
/* ------------------------------------------------------------------ */

test("Linear state types map to the board without relying on editable names", () => {
  assert.equal(statusForLinearState({ id: "s", name: "Icebox", type: "backlog" }), "backlog");
  assert.equal(statusForLinearState({ id: "s", name: "Todo", type: "unstarted" }), "planned");
  assert.equal(statusForLinearState({ id: "s", name: "Doing", type: "started" }), "in_progress");
  assert.equal(statusForLinearState({ id: "s", name: "Code Review", type: "started" }), "in_review");
  assert.equal(statusForLinearState({ id: "s", name: "Shipped", type: "completed" }), "done");
});

test("an explicit state map overrides the heuristic in both directions", () => {
  const states = [
    { id: "s_backlog", name: "Backlog", type: "backlog" },
    { id: "s_started", name: "Doing", type: "started" },
  ];
  assert.equal(
    statusForLinearState({ id: "s_started", name: "Doing", type: "started" }, {
      statusMap: { s_started: "in_review" },
    }),
    "in_review",
  );
  assert.equal(
    linearStateForStatus("backlog", states, { stateMap: { backlog: "s_started" } })?.id,
    "s_started",
  );
});

test("integration config keeps credentials out of the browser view", () => {
  const config = { apiKey: "secret", teamId: "team_1", nested: { token: "nested-secret" } };
  const redacted = redactConfig(config);
  assert.equal("secret" in redacted, false);
  assert.equal(redacted.hasApiKey, true);
  assert.equal((redacted.nested as Record<string, unknown>).hasToken, true);

  const merged = mergeIntegrationConfig({ apiKey: "old", teamId: "team_1" }, { apiKey: "", teamId: "team_2" });
  assert.equal(merged.apiKey, "old");
  assert.equal(merged.teamId, "team_2");
});

/* ------------------------------------------------------------------ */
/* Pagination                                                               */
/* ------------------------------------------------------------------ */

test("issue paging reads every page instead of stopping at 500", async () => {
  const total = 617;
  const nodes = Array.from({ length: total }, (_, index) =>
    issueNode({
      id: `issue_${index + 1}`,
      identifier: `ENG-${index + 1}`,
      number: index + 1,
    }),
  );
  const calls: number[] = [];
  const fetchImpl: FetchLike = async (_url, init) => {
    const body = JSON.parse(init?.body ?? "{}") as { variables?: any };
    const variables = body.variables ?? {};
    const first = Math.max(1, Number(variables.first ?? 100));
    const offset = variables.after == null ? 0 : Number(variables.after);
    const start = Number.isFinite(offset) ? Math.max(0, offset) : 0;
    calls.push(first);
    const page = nodes.slice(start, start + first);
    const next = start + page.length;
    const hasNextPage = next < nodes.length;
    return {
      ok: true,
      status: 200,
      json: async () => ({
        data: {
          issues: {
            nodes: page,
            pageInfo: { hasNextPage, endCursor: hasNextPage ? String(next) : null },
          },
        },
      }),
    };
  };

  const client = createLinearClient(
    parseLinearConfig({ apiKey: "lin_api_test", teamId: "team_uuid" }),
    fetchImpl,
  );
  const issues = await client.issues("team_uuid");

  assert.equal(issues.length, total);
  assert.equal(issues[0]!.identifier, "ENG-1");
  assert.equal(issues[total - 1]!.identifier, `ENG-${total}`);
  assert.equal(calls.length, Math.ceil(total / 100), "each page should be requested once");
  assert.ok(calls.every((size) => size <= 100), "no page should exceed Linear's server limit");
});

test("an explicit issue cap still limits the pages read", async () => {
  const nodes = Array.from({ length: 350 }, (_, index) =>
    issueNode({ id: `issue_${index + 1}`, identifier: `ENG-${index + 1}`, number: index + 1 }),
  );
  let requests = 0;
  const fetchImpl: FetchLike = async (_url, init) => {
    const body = JSON.parse(init?.body ?? "{}") as { variables?: any };
    const variables = body.variables ?? {};
    requests += 1;
    const first = Math.max(1, Number(variables.first ?? 100));
    const start = variables.after == null ? 0 : Number(variables.after);
    const page = nodes.slice(start, start + first);
    const next = start + page.length;
    const hasNextPage = next < nodes.length;
    return {
      ok: true,
      status: 200,
      json: async () => ({
        data: {
          issues: {
            nodes: page,
            pageInfo: { hasNextPage, endCursor: hasNextPage ? String(next) : null },
          },
        },
      }),
    };
  };

  const client = createLinearClient(
    parseLinearConfig({ apiKey: "lin_api_test", teamId: "team_uuid" }),
    fetchImpl,
  );
  const issues = await client.issues("team_uuid", { max: 150 });

  assert.equal(issues.length, 150);
  assert.equal(requests, 2);
});

/* ------------------------------------------------------------------ */
/* Sync                                                                      */
/* ------------------------------------------------------------------ */

test("an issue moved to Started in Linear updates the card but never starts an agent", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedIntegration(db);

  const { remote, fetchImpl } = fakeLinear({ issues: [issueNode()] });
  await syncLinearIntegration(db, "int_1", { fetchImpl });

  let task = await db.one<Record<string, any>>(
    `select * from project_tasks where external_id = 'issue_1'`,
  );
  assert.ok(task);
  assert.equal(task.status, "planned");
  assert.equal(task.external_identifier, "ENG-1");
  assert.equal(task.external_number, 1);
  assert.equal(task.external_source, "linear");

  // Linear moves the ticket and assigns it. That is an external change: it
  // must update the card and assignee, but there must be no workstream/run.
  remote.issues[0]!.state = { id: "state_started", name: "In Progress", type: "started" };
  remote.issues[0]!.assignee = { id: "user_other", name: "Someone Else", email: "other@example.test" };
  remote.issues[0]!.title = "Ship onboarding v2";
  remote.issues[0]!.updatedAt = "2026-01-03T10:00:00.000Z";

  await syncLinearIntegration(db, "int_1", { fetchImpl });

  task = await db.one<Record<string, any>>(
    `select * from project_tasks where external_id = 'issue_1'`,
  );
  assert.ok(task);
  assert.equal(task.status, "in_progress");
  assert.equal(task.title, "Ship onboarding v2");
  assert.equal(task.assignee_id, "user_other");
  assert.equal(task.assignee_name, "Someone Else");

  const workstreams = await db.one<Record<string, any>>(`select count(*)::int as n from workstreams`);
  assert.equal(Number(workstreams?.n ?? 0), 0, "external status changes must not start work");
});

test("sync imports a team with more than 500 issues", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedIntegration(db);

  const total = 503;
  const issues = Array.from({ length: total }, (_, index) =>
    issueNode({
      id: `issue_${index + 1}`,
      identifier: `ENG-${index + 1}`,
      number: index + 1,
      title: `Issue ${index + 1}`,
    }),
  );
  const { fetchImpl } = fakeLinear({ issues });
  const summary = await syncLinearIntegration(db, "int_1", { fetchImpl });

  assert.equal(summary.imported, total);
  const count = await db.one<Record<string, any>>(
    `select count(*)::int as n from project_tasks where external_source = 'linear'`,
  );
  assert.equal(Number(count?.n ?? 0), total);
});

test("a local edit is pushed back to Linear instead of being overwritten by the next pull", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedIntegration(db);

  const { remote, fetchImpl } = fakeLinear({ issues: [issueNode()] });
  await syncLinearIntegration(db, "int_1", { fetchImpl });
  const task = await db.one<Record<string, any>>(
    `select * from project_tasks where external_id = 'issue_1'`,
  );
  assert.ok(task);

  await db.rows(
    `update project_tasks set title = 'Renamed on our board', status = 'in_progress', updated_at = now() where id = $1`,
    [task.id],
  );

  await syncLinearIntegration(db, "int_1", { fetchImpl });

  assert.equal(remote.issues[0]!.title, "Renamed on our board");
  assert.equal(remote.issues[0]!.state?.id, "state_started");
  assert.equal(remote.updates.length, 1);

  const after = await projectTask(db, task.id);
  assert.equal(after?.title, "Renamed on our board", "the local edit remains authoritative");
  assert.equal(after?.status, "in_progress");
});

test("claiming a ticket assigns it to the connected user and records the assignee", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedIntegration(db);
  const { remote, fetchImpl } = fakeLinear({ issues: [issueNode()] });
  await syncLinearIntegration(db, "int_1", { fetchImpl });
  const task = await db.one<Record<string, any>>(
    `select * from project_tasks where external_id = 'issue_1'`,
  );
  assert.ok(task);

  const claim = await claimLinearTask(db, String(task.id), { fetchImpl });
  assert.equal(claim.ok, true);
  assert.equal(claim.claimed, true);
  assert.equal(claim.assignee?.id, "user_me");
  assert.equal(remote.issues[0]!.assignee?.id, "user_me");

  const after = await projectTask(db, String(task.id));
  assert.equal(after?.assignee_id, "user_me");
  assert.equal(after?.assignee_name, "Autopilot");
});

test("a card dragged to In Progress and claimed is pushed to Linear, not pulled back by a later edit", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedIntegration(db);
  const { remote, fetchImpl } = fakeLinear({ issues: [issueNode()] });
  await syncLinearIntegration(db, "int_1", { fetchImpl });
  const task = await db.one<Record<string, any>>(`select * from project_tasks where external_id = 'issue_1'`);
  assert.ok(task);

  // The board drop: the card moves, then the start path claims the ticket.
  await db.rows(`update project_tasks set status = 'in_progress', updated_at = now() where id = $1`, [task.id]);
  assert.equal((await claimLinearTask(db, String(task.id), { fetchImpl })).ok, true);
  // Someone edits the ticket in Linear before the next sync.
  remote.issues[0]!.description = "Edited in Linear.";
  remote.issues[0]!.updatedAt = "2026-01-04T10:00:00.000Z";

  await syncLinearIntegration(db, "int_1", { fetchImpl });

  assert.equal((await projectTask(db, String(task.id)))?.status, "in_progress", "the move sticks");
  assert.equal(remote.issues[0]!.state?.id, "state_started", "and reaches Linear");
});

test("a card moved while a sync is talking to Linear keeps its move", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedIntegration(db);
  const linear = fakeLinear({
    issues: [issueNode(), issueNode({ id: "issue_2", identifier: "ENG-2", number: 2, title: "Second" })],
  });
  await syncLinearIntegration(db, "int_1", { fetchImpl: linear.fetchImpl });
  const [first, second] = await db.rows<Record<string, any>>(
    `select * from project_tasks where external_source = 'linear' order by external_number`,
  );
  assert.ok(first && second);

  // The next pass pushes ENG-1 (renamed here) and pulls ENG-2 (renamed in
  // Linear). While ENG-1's push is in flight the user drags ENG-2's card.
  await db.rows(`update project_tasks set title = 'Renamed here', updated_at = now() where id = $1`, [first.id]);
  linear.remote.issues[1]!.title = "Renamed in Linear";
  linear.remote.issues[1]!.updatedAt = "2026-01-04T10:00:00.000Z";
  const fetchImpl: FetchLike = async (url, init) => {
    if ((init?.body ?? "").includes("IssueUpdate") && (init?.body ?? "").includes("issue_1")) {
      await db.rows(`update project_tasks set status = 'in_review', updated_at = now() where id = $1`, [second.id]);
    }
    return linear.fetchImpl(url, init);
  };
  await syncLinearIntegration(db, "int_1", { fetchImpl });
  assert.equal((await projectTask(db, String(second.id)))?.status, "in_review", "the pull did not overwrite the drag");

  await syncLinearIntegration(db, "int_1", { fetchImpl: linear.fetchImpl });
  assert.equal((await projectTask(db, String(second.id)))?.status, "in_review", "nor did the next pass");
  assert.equal(linear.remote.issues[1]!.state?.id, "state_review");
});

test("local cards without a ticket are exported when the connection allows it", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedIntegration(db);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_local','proj_1','Write the migration','Add the column.','planned',0)`,
  );

  const { remote, fetchImpl } = fakeLinear({ issues: [] });
  await syncLinearIntegration(db, "int_1", { fetchImpl });

  assert.equal(remote.creates.length, 1);
  assert.equal(remote.creates[0]!.title, "Write the migration");
  const task = await projectTask(db, "ptask_local");
  assert.equal(task?.external_source, "linear");
  assert.equal(task?.external_identifier, "ENG-1");
  assert.equal(task?.status, "planned");
});


test('cancelled tasks map to the provider cancellation state instead of Done',()=>{
 const cancelled={id:'cancel',name:'Canceled',type:'canceled'};
 assert.equal(statusForLinearState(cancelled),'cancelled');
 assert.equal(linearStateForStatus('cancelled',[cancelled])?.id,'cancel');
 assert.equal(linearStateForStatus('done',[cancelled]),null);
 assert.equal(parseLinearConfig({stateMap:{cancelled:'cancel'}}).stateMap.cancelled,'cancel');
});

test("a ticket's Linear uploads are fetched with the API key, and nothing else is", () => {
  assert.deepEqual(linearImageRequest("https://uploads.linear.app/org/file/shot.png", "lin_api_x"), {
    url: "https://uploads.linear.app/org/file/shot.png",
    headers: { authorization: "lin_api_x" },
  });
  assert.equal(linearImageRequest("https://example.com/shot.png", "lin_api_x"), null);
  assert.equal(linearImageRequest("http://uploads.linear.app/shot.png", "lin_api_x"), null);
});
