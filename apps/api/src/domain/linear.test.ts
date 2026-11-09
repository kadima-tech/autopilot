import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import type { Db } from "../db";
import {
  claimLinearTask,
  linearStateForStatus,
  statusForLinearState,
  syncLinearIntegration,
  type FetchLike,
} from "./linear";
import { mergeIntegrationConfig, redactConfig } from "./project-integrations";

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
      return ok({
        issues: {
          nodes: remote.issues,
          pageInfo: { hasNextPage: false, endCursor: null },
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

async function makeDb(): Promise<{ db: Db; client: PGlite }> {
  const client = new PGlite();
  await client.waitReady;
  const db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query(sql, params as any[])).rows as T[],
    one: async <T>(sql: string, params: unknown[] = []) => {
      const rows = (await client.query(sql, params as any[])).rows as T[];
      return rows[0] ?? null;
    },
    exec: async (sql: string) => {
      await client.exec(sql);
    },
    tx: async <T>(fn: (inner: Db) => Promise<T>) => fn(db as Db),
    close: async () => {},
  } as Db;
  await db.exec(SCHEMA);
  for (const migration of MIGRATIONS) await db.exec(migration);
  return { db, client };
}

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
/* Sync                                                                      */
/* ------------------------------------------------------------------ */

test("an issue moved to Started in Linear updates the card but never starts an agent", async (t) => {
  const { db, client } = await makeDb();
  t.after(() => client.close());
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

test("a local edit is pushed back to Linear instead of being overwritten by the next pull", async (t) => {
  const { db, client } = await makeDb();
  t.after(() => client.close());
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
  const { db, client } = await makeDb();
  t.after(() => client.close());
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

test("local cards without a ticket are exported when the connection allows it", async (t) => {
  const { db, client } = await makeDb();
  t.after(() => client.close());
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
