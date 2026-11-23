import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { parseCommand } from "@autopilot/contracts";
import type { Db } from "../db";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { connectComputers } from "./agent-slots.fixture";
import { getProjectTaskView } from "./project-tasks";
import { startBuiltinPlugins } from "../plugins/testing";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { configureAccount, openMemoryDb, seedAccounts } from "../db/testing";

const run = promisify(execFile);

/** The fetch a tracker is handed in place of the network. */
type FetchLike = (url: string, init?: { body?: string }) => Promise<{ ok: boolean; status: number; json(): Promise<unknown> }>;

async function git(args: string[], cwd: string) {
  return run("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test",
      GIT_AUTHOR_EMAIL: "test@example.test",
      GIT_COMMITTER_NAME: "Test",
      GIT_COMMITTER_EMAIL: "test@example.test",
    },
  });
}

test("continuing a workstream keeps the planning-task and issue link", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-fork-task-"));
  const repoPath = path.join(root, "repo");
  const dataDir = path.join(root, "data");
  const db = await seedAccounts(await openMemoryDb());
  await startBuiltinPlugins(db);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  await git(["init", "-b", "main", repoPath], root);
  await writeFile(path.join(repoPath, "README.md"), "# test\n");
  await git(["add", "."], repoPath);
  await git(["commit", "-m", "init"], repoPath);

  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','local',$1,$2,'main')`,
    [path.join(root, "mirror"), repoPath],
  );
  await db.rows(
    `insert into project_tasks
       (id, project_id, title, objective, status, sort_order, external_source, external_id,
        external_identifier, external_number, external_metadata)
     values ('ptask_42','proj_1','Ship onboarding','Make the first run obvious.','in_progress',0,
             'github','101','acme/web#42',42,$1::jsonb)`,
    [JSON.stringify({ provider: "github", repository: { owner: "acme", repo: "web" } })],
  );
  await db.rows(
    `insert into workstreams
       (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch,
        external_source, external_id)
     values ('ws_source','proj_1','ptask_42','repo_1','Ship onboarding','Make it obvious.','needs_action',
             'agent/gh-42-ship-onboarding-abcde','main','github','acme/web#42')`,
  );

  const commands = new CommandService(
    db,
    new EventStore(db),
    new RepoManager(dataDir),
    {} as AppUpdater,
  );
  const result = await commands.execute({
    type: "workstream.forkTranscript",
    payload: { workstreamId: "ws_source", archiveSource: false },
  });

  assert.equal(result.ok, true, result.error);
  const created = await db.one<Record<string, any>>(
    `select * from workstreams where id = $1`,
    [String(result.result?.workstreamId)],
  );
  assert.equal(created?.project_task_id, "ptask_42", "the continued workstream remains on the card");
  assert.equal(created?.external_source, "github");
  assert.equal(created?.external_id, "acme/web#42");
  assert.match(String(created?.branch ?? ""), /^agent\/gh-42-/);
});

test("moving a Linear-backed card to In Progress claims the ticket and starts an agent", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-autostart-"));
  const repoPath = path.join(root, "repo");
  const dataDir = path.join(root, "data");
  const db = await seedAccounts(await openMemoryDb());
  await startBuiltinPlugins(db);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  await git(["init", "-b", "main", repoPath], root);
  await writeFile(path.join(repoPath, "README.md"), "# test\n");
  await git(["add", "."], repoPath);
  await git(["commit", "-m", "init"], repoPath);

  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout',$1::jsonb)`,
    [JSON.stringify({ planning: { autonomy: "delegate", maxWorkers: 2 } })],
  );
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','local',$1,$2,'main')`,
    [path.join(root, "mirror"), repoPath],
  );
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int_1','proj_1','linear','Linear',$1::jsonb)`,
    [JSON.stringify({ apiKey: "lin_api_test", teamId: "team_1" })],
  );
  await db.rows(
    `insert into project_tasks
       (id, project_id, title, objective, status, sort_order, external_source, external_id,
        external_identifier, external_number)
     values ('ptask_1','proj_1','Ship onboarding','Make the first run obvious.','planned',0,
             'linear','issue_1','ENG-1',1)`,
  );

  const updates: Array<Record<string, unknown>> = [];
  const fetchImpl: FetchLike = async (_url, init) => {
    const body = JSON.parse(init?.body ?? "{}") as { query?: string; variables?: any };
    if ((body.query ?? "").includes("Viewer")) {
      return {
        ok: true,
        status: 200,
        json: async () => ({ data: { viewer: { id: "user_me", name: "Autopilot", email: null } } }),
      };
    }
    if ((body.query ?? "").includes("IssueUpdate")) {
      updates.push(body.variables?.input ?? {});
      return {
        ok: true,
        status: 200,
        json: async () => ({
          data: {
            issueUpdate: {
              success: true,
              issue: {
                id: "issue_1",
                identifier: "ENG-1",
                number: 1,
                title: "Ship onboarding",
                description: "Make the first run obvious.",
                url: "https://linear.app/acme/issue/ENG-1",
                updatedAt: "2026-01-02T10:00:00.000Z",
                priority: 1,
                state: { id: "state_started", name: "In Progress", type: "started" },
                assignee: { id: "user_me", name: "Autopilot", email: null },
                team: { id: "team_1", key: "ENG", name: "Engineering" },
              },
            },
          },
        }),
      };
    }
    throw new Error(`Unexpected query: ${(body.query ?? "").slice(0, 60)}`);
  };

  // The claim uses the global fetch path, so this test sets it for the duration
  // of the command instead of threading a fetch implementation through every
  // command signature.
  const previousFetch = globalThis.fetch;
  globalThis.fetch = fetchImpl as unknown as typeof fetch;
  t.after(() => {
    globalThis.fetch = previousFetch;
  });

  const commands = new CommandService(
    db,
    new EventStore(db),
    new RepoManager(dataDir),
    {} as AppUpdater,
  );
  const result = await commands.execute({
    type: "projectTask.reorder",
    payload: { taskId: "ptask_1", status: "in_progress", taskIds: ["ptask_1"], trigger: "drag" },
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true);
  assert.equal(updates.length, 1);
  assert.equal(updates[0]?.assigneeId, "user_me");

  const task = await db.one<Record<string, any>>(`select * from project_tasks where id = 'ptask_1'`);
  assert.equal(task?.status, "in_progress");
  assert.equal(task?.assignee_id, "user_me");

  const workstreams = await db.one<Record<string, any>>(`select count(*)::int as n from workstreams`);
  assert.equal(Number(workstreams?.n ?? 0), 1);
  const runs = await db.one<Record<string, any>>(`select count(*)::int as n from runs`);
  assert.equal(Number(runs?.n ?? 0), 1);
});

interface StartFixture {
  root: string;
  repoPath: string;
  dataDir: string;
  db: Db;
  commands: CommandService;
}

/**
 * A local project and repository with one planned feature ticket. The real
 * createTask path needs a git repository because an eligible start creates a
 * workstream worktree, so the fixture commits an empty README rather than
 * stubbing that step out.
 */
async function startFixture(
  t: { after: (fn: () => Promise<void>) => void },
  options: { autonomy?: "review" | "board" | "delegate"; maxWorkers?: number; task?: Record<string, unknown> } = {},
): Promise<StartFixture> {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-board-start-"));
  const repoPath = path.join(root, "repo");
  const dataDir = path.join(root, "data");
  const db = await seedAccounts(await openMemoryDb());
  await startBuiltinPlugins(db);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  await git(["init", "-b", "main", repoPath], root);
  await writeFile(path.join(repoPath, "README.md"), "# test\n");
  await git(["add", "."], repoPath);
  await git(["commit", "-m", "init"], repoPath);

  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout',$1::jsonb)`,
    [
      JSON.stringify({
        planning: {
          autonomy: options.autonomy ?? "delegate",
          maxWorkers: options.maxWorkers ?? 2,
        },
      }),
    ],
  );
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','local',$1,$2,'main')`,
    [path.join(root, "mirror"), repoPath],
  );
  const task = {
    id: "ptask_1",
    title: "Ship onboarding",
    objective: "Make the first run obvious.",
    status: "planned",
    ...(options.task ?? {}),
  };
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ($1,'proj_1',$2,$3,$4,0)`,
    [task.id, task.title, task.objective, task.status],
  );

  const commands = new CommandService(
    db,
    new EventStore(db),
    new RepoManager(dataDir),
    {} as AppUpdater,
  );
  return { root, repoPath, dataDir, db, commands };
}

async function drop(
  commands: CommandService,
  taskId = "ptask_1",
  trigger: "drag" | "reorder" | "keyboard" | "status_edit" | "board" = "drag",
  actorId = "local-user",
) {
  return commands.execute(
    parseCommand({
      type: "projectTask.reorder",
      payload: { taskId, status: "in_progress", taskIds: [taskId], trigger },
    }),
    actorId,
  );
}

test("a user drop starts one worker and records the trigger and actor", async (t) => {
  const f = await startFixture(t);

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true);
  assert.equal(result.result?.startState, "started");
  assert.equal(typeof result.result?.workstreamId, "string");

  const workstreams = await f.db.rows<Record<string, any>>(`select * from workstreams`);
  assert.equal(workstreams.length, 1);
  assert.equal(workstreams[0]?.project_task_id, "ptask_1");
  const runs = await f.db.rows<Record<string, any>>(`select * from runs`);
  assert.equal(runs.length, 1);
  assert.equal(runs[0]?.status, "queued");

  const startedEvent = await f.db.one<Record<string, any>>(
    `select actor_id, payload from events
      where workstream_id = $1 and type = 'project_task.started'`,
    [String(workstreams[0]?.id)],
  );
  assert.equal(startedEvent?.actor_id, "local-user");
  assert.equal(startedEvent?.payload?.trigger, "drag");
  assert.equal(startedEvent?.payload?.projectTaskId, "ptask_1");

  const task = await f.db.one<Record<string, any>>(`select sync_state from project_tasks where id = 'ptask_1'`);
  assert.equal(task?.sync_state?.lastStart?.actor, "local-user");
  assert.equal(task?.sync_state?.lastStart?.trigger, "drag");
  assert.equal(task?.sync_state?.lastStart?.state, "started");
});

test("a drop from a board that has not seen the latest In Progress cards still starts its worker", async (t) => {
  const f = await startFixture(t);
  // Since the client last read the board, another project's card and one of
  // this project's entered In Progress. The client's order lists neither.
  await f.db.rows(`insert into projects (id, name, slug) values ('proj_2','Other','other')`);
  await f.db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order) values
       ('ptask_other','proj_2','Elsewhere','Started in another window.','in_progress',0),
       ('ptask_mine','proj_1','Mine','Started by a teammate.','in_progress',1)`,
  );

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true);
  assert.deepEqual(result.result?.taskIds, ["ptask_other", "ptask_mine", "ptask_1"]);
  const workstreams = await f.db.rows<Record<string, any>>(`select project_task_id from workstreams`);
  assert.deepEqual(workstreams.map((ws) => ws.project_task_id), ["ptask_1"]);
});

test("a second drop and a concurrent double drop cannot start a second worker", async (t) => {
  const f = await startFixture(t);

  const first = await drop(f.commands);
  assert.equal(first.result?.started, true);
  const second = await drop(f.commands);
  assert.equal(second.ok, true, second.error);
  assert.equal(second.result?.started, false);
  assert.equal(second.result?.startState, "already_running");
  assert.match(String(second.result?.startMessage ?? ""), /active worker/i);
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from workstreams`))?.n ?? 0),
    1,
  );

  // A fresh ticket gets two board requests before either start has committed.
  // The first card is parked back in Planned so the In Progress destination
  // column is a clean single-card list for the new drop.
  await f.db.rows(`update project_tasks set status = 'planned' where id = 'ptask_1'`);
  await f.db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_2','proj_1','Second ticket','Double drop.','planned',1)`,
  );
  const [a, b] = await Promise.all([drop(f.commands, "ptask_2"), drop(f.commands, "ptask_2")]);
  assert.equal(a.ok, true, a.error);
  assert.equal(b.ok, true, b.error);
  assert.equal(
    Number(
      (await f.db.one<Record<string, any>>(
        `select count(*)::int as n from workstreams where project_task_id = 'ptask_2'`,
      ))?.n ?? 0,
    ),
    1,
    "one board gesture wins and the other reports the existing worker",
  );
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from runs`))?.n ?? 0),
    2,
    "one run for each of the two started tickets",
  );
});

test("external and editor status changes never start a worker", async (t) => {
  const f = await startFixture(t);

  // This is the shape the tracker sync uses: it writes the agreed status
  // straight to the row and never goes through the board command.
  await f.db.rows(`update project_tasks set status = 'in_progress' where id = 'ptask_1'`);
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from workstreams`))?.n ?? 0),
    0,
  );

  // The generic API/editor update path also records status without starting an
  // engineering worker. Starting engineering remains the drag or Spawn action.
  await f.db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_2','proj_1','API moved','External write.','planned',1)`,
  );
  const updated = await f.commands.execute(
    parseCommand({
      type: "projectTask.update",
      payload: { taskId: "ptask_2", status: "in_progress", trigger: "status_edit" },
    }),
  );
  assert.equal(updated.ok, true, updated.error);
  assert.equal(updated.result?.started, undefined);
  assert.equal(
    Number(
      (await f.db.one<Record<string, any>>(
        `select count(*)::int as n from workstreams where project_task_id = 'ptask_2'`,
      ))?.n ?? 0,
    ),
    0,
  );

  // A design status write from the API has the same rule: only the editor's
  // explicit status edit is a user start. The command path alone is not enough.
  await f.db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, design_for_task_id)
     values ('ptask_design_api','proj_1','Design via API','No start.','planned',2,'design','ptask_2')`,
  );
  const designUpdate = await f.commands.execute(
    parseCommand({
      type: "projectTask.update",
      payload: { taskId: "ptask_design_api", status: "in_progress" },
    }),
  );
  assert.equal(designUpdate.ok, true, designUpdate.error);
  assert.equal(designUpdate.result?.started, undefined);
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from chat_turns where surface = 'design'`))?.n ?? 0),
    0,
  );
});

test("a feature blocked by an unapproved design refuses with a readable message", async (t) => {
  const f = await startFixture(t, { task: { needsDesign: true } });
  await f.db.rows(`update project_tasks set needs_design = true where id = 'ptask_1'`);
  await f.db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, design_for_task_id)
     values ('ptask_design','proj_1','Design: checkout','Design the checkout.','planned',0,'design','ptask_1')`,
  );
  await f.db.rows(
    `insert into design_reviews
       (id, project_id, project_task_id, design_for_task_id, title, brief, mode, status, stage)
     values ('dreview_1','proj_1','ptask_design','ptask_1','Checkout design','Brief.','annotated-spec','in_progress','brief')`,
  );

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, false);
  assert.equal(result.result?.startState, "refused");
  assert.match(String(result.result?.startError ?? ""), /blocked by design/i);
  assert.match(String(result.result?.startError ?? ""), /Design: checkout/);
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from workstreams`))?.n ?? 0),
    0,
  );
  const task = await f.db.one<Record<string, any>>(`select sync_state from project_tasks where id = 'ptask_1'`);
  assert.match(String(task?.sync_state?.lastStartError ?? ""), /blocked by design/i);

  // Approving the design clears the derived gate; the same ticket then starts
  // without creating a second design ticket.
  await f.db.rows(
    `update design_reviews set status = 'approved', stage = 'spec'
      where design_for_task_id = 'ptask_1'`,
  );
  const approved = await drop(f.commands);
  assert.equal(approved.ok, true, approved.error);
  assert.equal(approved.result?.started, true);
  assert.equal(approved.result?.startState, "started");
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from project_tasks where kind = 'design'`))?.n ?? 0),
    1,
    "approval reuses the linked design ticket",
  );
});

test("a human can skip the design gate with a reason, delegate, and re-enable it", async (t) => {
  const f = await startFixture(t, { task: { needsDesign: true } });
  await f.db.rows(`update project_tasks set needs_design = true where id = 'ptask_1'`);
  await f.db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, design_for_task_id)
     values ('ptask_design','proj_1','Design: checkout','Design the checkout.','planned',0,'design','ptask_1')`,
  );
  await f.db.rows(
    `insert into design_reviews
       (id, project_id, project_task_id, design_for_task_id, title, brief, mode, status, stage)
     values ('dreview_1','proj_1','ptask_design','ptask_1','Checkout design','Brief.','annotated-spec','in_progress','brief')`,
  );
  const run = (type: string, payload: Record<string, unknown>) =>
    f.commands.execute(parseCommand({ type, payload } as any));

  // A missing or blank reason is rejected before it reaches the domain.
  assert.throws(() => parseCommand({ type: "projectTask.skipDesign", payload: { taskId: "ptask_1", reason: "   " } } as any));
  assert.throws(() => parseCommand({ type: "projectTask.skipDesign", payload: { taskId: "ptask_1" } } as any));
  assert.equal((await run("projectTask.reenableDesign", { taskId: "ptask_1" })).ok, false, "nothing to re-enable yet");

  const skipped = await run("projectTask.skipDesign", { taskId: "ptask_1", reason: "Copy-only change" });
  assert.equal(skipped.ok, true, skipped.error);
  assert.equal((await run("projectTask.skipDesign", { taskId: "ptask_1", reason: "again" })).ok, false);

  const view = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(view?.designBlock, null);
  assert.equal(view?.designSkip?.reason, "Copy-only change");
  assert.ok(view?.designSkip?.skippedBy);
  assert.ok(view?.designSkip?.skippedAt);
  // A skip is not an approval: no spec, and the design review is untouched.
  assert.equal(view?.designSpec, null);
  const review = await f.db.one<Record<string, any>>(`select status, pinned_spec_version_id from design_reviews where id = 'dreview_1'`);
  assert.equal(review?.status, "in_progress");
  assert.equal(review?.pinned_spec_version_id, null);

  const started = await drop(f.commands);
  assert.equal(started.result?.started, true, started.error);

  // Re-enabling restores the block and keeps exactly one design ticket.
  const reenabled = await run("projectTask.reenableDesign", { taskId: "ptask_1" });
  assert.equal(reenabled.ok, true, reenabled.error);
  const restored = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(restored?.designSkip, null);
  assert.equal(restored?.designBlock?.designTaskId, "ptask_design");
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from project_tasks where kind = 'design'`))?.n ?? 0),
    1,
  );
});

test("an open split refuses to start a worker; accepting the risk records it and starts through the normal path", async (t) => {
  const f = await startFixture(t, { autonomy: "review" });
  const run = (type: string, payload: Record<string, unknown>, actor = "Sjaak Meulen") =>
    f.commands.execute(parseCommand({ type, payload } as any), actor);
  const discovery = {
    status: "split_proposed",
    inspected: ["Webhook dispatcher"],
    couldNotInspect: [],
    risks: ["Duplicate customer webhooks on replay"],
    summary: "Two risks.",
    recommendation: "split",
    missingAccess: null,
    packages: [
      { title: "Make delivery idempotent", risk: "Prevents duplicate webhooks." },
      { title: "Route through the queue", risk: "Gives operators a rollback path." },
    ],
    decision: null,
    workstreamId: null,
    updatedAt: new Date().toISOString(),
  };
  await f.db.rows(`update project_tasks set discovery = $1::jsonb where id = 'ptask_1'`, [JSON.stringify(discovery)]);

  // Nothing is implemented while the decision is open: a drop is refused, no worker, no approval.
  const refused = await drop(f.commands);
  assert.equal(refused.result?.started, false);
  assert.match(String(refused.result?.startError ?? ""), /waiting on you/);
  assert.equal(Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from workstreams`))?.n), 0);
  assert.equal(Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from approvals`))?.n), 0);

  const accepted = await run("projectTask.decideDiscovery", { taskId: "ptask_1", decision: "accept_risk" });

  assert.equal(accepted.ok, true, accepted.error);
  // The existing worker-start approval applies (review autonomy); no second kind of approval exists.
  assert.equal(accepted.result?.started, true, JSON.stringify(accepted.result));
  assert.equal(accepted.result?.startState, "approval");
  const view = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(view?.discovery?.status, "risk_accepted");
  assert.equal(view?.discovery?.label, "Implementing · Risk accepted");
  assert.equal(view?.discovery?.decision?.kind, "accept_risk");
  assert.equal(view?.discovery?.decision?.decidedBy, "Sjaak Meulen");
  assert.ok(view?.discovery?.decision?.decidedAt);
  assert.deepEqual(view?.discovery?.decision?.accepted.sort(), [
    "Duplicate customer webhooks on replay",
    "Gives operators a rollback path.",
    "Prevents duplicate webhooks.",
  ]);
  assert.equal(Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from project_tasks`))?.n), 1, "accepting creates no packages");
});

test("a cancelled ticket refuses instead of starting", async (t) => {
  const f = await startFixture(t, { task: { status: "cancelled" } });

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, false);
  assert.equal(result.result?.startState, "refused");
  assert.match(String(result.result?.startError ?? ""), /Reopen this cancelled planning task/);
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from workstreams`))?.n ?? 0),
    0,
  );
});

async function seedRunningWork(f: StartFixture, count: number) {
  for (let i = 0; i < count; i += 1) {
    await f.db.rows(
      `insert into workstreams (id, project_id, title, branch, status)
       values ($1,'proj_1','Running work',$2,'running')`,
      [`ws_running_${i}`, `agent/running-${i}`],
    );
    await f.db.rows(`insert into tasks (id, workstream_id, title) values ($1,$2,'Running work')`, [`task_running_${i}`, `ws_running_${i}`]);
    await f.db.rows(
      `insert into runs (id, task_id, workstream_id, adapter, status) values ($1,$2,$3,'codex','running')`,
      [`run_running_${i}`, `task_running_${i}`, `ws_running_${i}`],
    );
  }
}

test("a project starts more workers than its old cap while its computers have free slots", async (t) => {
  // The old project cap was maxWorkers; a saved value no longer limits the project.
  const f = await startFixture(t, { maxWorkers: 2 });
  await seedRunningWork(f, 4);
  await connectComputers(f.db, f.commands, [{ id: "rt_studio", name: "Studio", max: 10, active: 4 }]);

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true, String(result.result?.startError ?? ""));
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from runs where status = 'running'`))?.n ?? 0),
    4,
    "the running work is untouched",
  );
});

test("a full fleet refuses the drop once, naming the computer and its limit", async (t) => {
  const f = await startFixture(t, { maxWorkers: 8 });
  await seedRunningWork(f, 1);
  await connectComputers(f.db, f.commands, [{ id: "rt_studio", name: "Studio", max: 1, active: 1 }]);

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, false);
  assert.equal(result.result?.startState, "refused");
  const error = String(result.result?.startError ?? "");
  assert.match(error, /Studio runs 1 of 1 agents at once/);
  assert.match(error, /frees up as soon as running work finishes/);
  assert.doesNotMatch(error, /project worker limit/i);
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from workstreams`))?.n ?? 0),
    1,
    "the running workstream is untouched and no new one was created",
  );
});

test("with no computer connected the drop still queues, as before", async (t) => {
  const f = await startFixture(t);
  await connectComputers(f.db, f.commands, []);

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true, String(result.result?.startError ?? ""));
});

test("project autonomy requiring approval creates exactly one pending approval", async (t) => {
  const f = await startFixture(t, { autonomy: "board", maxWorkers: 2 });

  const result = await drop(f.commands);

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true);
  assert.equal(result.result?.startState, "approval");
  assert.equal(result.result?.requiresApproval, true);
  assert.equal(typeof result.result?.approvalId, "string");
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from workstreams`))?.n ?? 0),
    1,
  );
  const run = await f.db.one<Record<string, any>>(`select * from runs`);
  assert.equal(run?.status, "pending_approval");
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from approvals`))?.n ?? 0),
    1,
  );

  const second = await drop(f.commands);
  assert.equal(second.ok, true, second.error);
  assert.equal(second.result?.started, false);
  assert.equal(second.result?.startState, "already_running");
  assert.match(String(second.result?.startMessage ?? ""), /waiting for approval/i);
  assert.equal(
    Number((await f.db.one<Record<string, any>>(`select count(*)::int as n from approvals`))?.n ?? 0),
    1,
    "a second drop does not create a second approval card",
  );
});

test("continuing on another harness drops the last run's account; the same harness keeps it", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-fork-account-"));
  const repoPath = path.join(root, "repo");
  const db = await seedAccounts(await openMemoryDb());
  await startBuiltinPlugins(db);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  await git(["init", "-b", "main", repoPath], root);
  await writeFile(path.join(repoPath, "README.md"), "# test\n");
  await git(["add", "."], repoPath);
  await git(["commit", "-m", "init"], repoPath);

  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','local',$1,$2,'main')`,
    [path.join(root, "mirror"), repoPath],
  );
  await db.rows(
    `insert into harness_profiles (id, harness_id, name) values ('prof_codex','codex','work'), ('prof_scripted','scripted','alt')`,
  );
  await configureAccount(db, "prof_codex", "codex");
  for (const [ws, adapter, profile] of [
    ["ws_codex", "codex", "prof_codex"],
    ["ws_scripted", "scripted", "prof_scripted"],
  ]) {
    await db.rows(
      `insert into workstreams (id, project_id, repo_id, title, objective, status, branch, base_branch)
       values ($1,'proj_1','repo_1','Stuck','Finish it.','needs_action',$2,'main')`,
      [ws, `agent/${ws}`],
    );
    await db.rows(`insert into tasks (id, workstream_id, title) values ($1,$2,'Stuck')`, [`task_${ws}`, ws]);
    await db.rows(
      `insert into runs (id, task_id, workstream_id, status, adapter, profile_id) values ($1,$2,$3,'failed',$4,$5)`,
      [`run_${ws}`, `task_${ws}`, ws, adapter, profile],
    );
  }

  const commands = new CommandService(
    db,
    new EventStore(db),
    new RepoManager(path.join(root, "data")),
    {} as AppUpdater,
  );
  const latestRun = async (workstreamId: unknown) =>
    db.one<Record<string, any>>(
      `select adapter, profile_id from runs where workstream_id = $1 order by created_at desc limit 1`,
      [String(workstreamId)],
    );

  const switched = await commands.execute({
    type: "workstream.forkTranscript",
    payload: { workstreamId: "ws_codex", archiveSource: false, adapter: "scripted" },
  });
  assert.equal(switched.ok, true, switched.error);
  assert.deepEqual(await latestRun(switched.result?.workstreamId), { adapter: "scripted", profile_id: null });

  const same = await commands.execute({
    type: "workstream.forkTranscript",
    payload: { workstreamId: "ws_scripted", archiveSource: false },
  });
  assert.equal(same.ok, true, same.error);
  assert.deepEqual(await latestRun(same.result?.workstreamId), { adapter: "scripted", profile_id: "prof_scripted" });

  const ambient = await commands.execute({
    type: "workstream.forkTranscript",
    payload: { workstreamId: "ws_scripted", archiveSource: false, adapter: "scripted", profileId: "" },
  });
  assert.equal(ambient.ok, true, ambient.error);
  assert.deepEqual(await latestRun(ambient.result?.workstreamId), { adapter: "scripted", profile_id: null });
});
