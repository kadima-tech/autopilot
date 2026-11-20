import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb, seedAccounts, seededAccount } from "../db/testing";
import { CommandService } from "./commands";
import { PlanningService } from "./planning";
import { getProjectTaskView } from "./project-tasks";
import { EventStore } from "./store";

type Row = Record<string, any>;

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug,configuration) values('p1','One','one',$1::jsonb)`, [
    JSON.stringify({ planning: { autonomy: "review", adapter: "codex", model: "codex/gpt-5", maxWorkers: 4 } }),
  ]);
  await db.rows(
    `insert into repos(id,project_id,name,default_branch,mirror_path) values('r1','p1','api','main','/tmp/r1')`,
  );
  await db.rows(
    `insert into project_tasks(id,project_id,title,objective) values('task_a','p1','Task A','Build A'),('task_b','p1','Task B','Build B')`,
  );
  await db.rows(
    `insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`,
    [JSON.stringify({ adapters: ["codex", "claude"], models: ["codex/gpt-5", "claude/opus", "claude/sonnet"] })],
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-worker-tests", "http://localhost");
  const conversation = await service.create("p1");
  await service.message(conversation.id, { text: "Help me plan", requestId: "first" });
  const lease = (await service.lease("rt", ["codex"]))!;
  return {
    db,
    commands,
    service,
    conversation,
    token: lease.tools!.token,
    close: () => db.close(),
  };
}

async function setWorker(
  f: Awaited<ReturnType<typeof fixture>>,
  taskId: string,
  payload: Record<string, unknown>,
) {
  return f.commands.execute({ type: "projectTask.worker", payload: { taskId, ...payload } } as any, "user");
}

async function delegate(f: Awaited<ReturnType<typeof fixture>>, key: string, taskId: string, action: Record<string, unknown> = {}) {
  const proposed = await f.service.tool(f.token, {
    tool: "action",
    input: {
      requestKey: key,
      reason: "Run the scoped ticket",
      action: { kind: "delegate", taskId, objective: "Deliver the outcome", risk: "low", ...action },
    },
  });
  const actionId = (proposed.result as any).actionId as string;
  return { actionId, result: await f.service.applyAction(actionId) };
}

async function taskView(f: Awaited<ReturnType<typeof fixture>>, taskId: string) {
  const view = await getProjectTaskView(f.db, taskId);
  assert.ok(view, "the ticket exists");
  return view;
}

test("a ticket runs on its chosen harness while another follows the project default", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.service.saveSettings("p1", {
    autonomy: "review",
    adapter: "codex",
    model: "codex/gpt-5",
    workerAdapter: "codex",
    workerModel: "codex/gpt-5",
    maxWorkers: 4,
  });

  const chosen = await setWorker(f, "task_a", {
    adapter: "claude",
    model: "claude/opus",
    profileId: seededAccount("claude"),
  });
  assert.equal(chosen.ok, true);

  await delegate(f, "a", "task_a");
  await delegate(f, "b", "task_b");

  const runs = await f.db.rows<Row>(
    `select r.adapter, r.model, r.profile_id, w.project_task_id
       from runs r join workstreams w on w.id = r.workstream_id
      order by r.created_at asc, r.id asc`,
  );
  const runA = runs.find((run) => run.project_task_id === "task_a")!;
  const runB = runs.find((run) => run.project_task_id === "task_b")!;
  assert.equal(runA.adapter, "claude");
  assert.equal(runA.model, "claude/opus");
  assert.equal(runA.profile_id, seededAccount("claude"));
  assert.equal(runB.adapter, "codex");
  assert.equal(runB.model, "codex/gpt-5");

  const a = await taskView(f, "task_a");
  const b = await taskView(f, "task_b");
  assert.equal(a.worker.explicit, true);
  assert.match(a.worker.label, /Claude Code/);
  assert.equal(a.worker.blocking, null);
  assert.equal(b.worker.explicit, false);
  assert.match(b.worker.label, /^Project default · Codex CLI/);
});

test("an unavailable explicit choice blocks and never falls back to the project default", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.service.saveSettings("p1", {
    autonomy: "review",
    adapter: "codex",
    model: "codex/gpt-5",
    workerAdapter: "codex",
    workerModel: "codex/gpt-5",
    maxWorkers: 4,
  });
  await setWorker(f, "task_a", { adapter: "grok", model: "grok/default" });

  const view = await taskView(f, "task_a");
  assert.equal(view.worker.explicit, true);
  assert.match(view.worker.blocking ?? "", /not installed on any online runtime/);

  const proposed = await f.service.tool(f.token, {
    tool: "action",
    input: {
      requestKey: "unavailable",
      reason: "Try the chosen harness",
      action: { kind: "delegate", taskId: "task_a", objective: "Deliver it", risk: "low" },
    },
  });
  const failed: any = await f.service.applyAction((proposed.result as any).actionId);
  assert.equal(failed.ok, false);
  if (!failed.ok) assert.match(failed.error ?? "", /not installed on any online runtime/);
  assert.equal(
    (await f.db.rows<Row>(`select id from workstreams where project_task_id = 'task_a'`)).length,
    0,
  );

  // A chosen account with no stored credential blocks with where to fix it.
  await setWorker(f, "task_b", {
    adapter: "claude",
    model: "claude/opus",
    profileId: "missing-account",
  });
  const missing = await taskView(f, "task_b");
  assert.equal(missing.worker.explicit, true);
  assert.match(missing.worker.blocking ?? "", /no working stored credential.*Settings → Accounts/);
});

test("a retry keeps the chosen harness and records a deliberate change on the new run", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.service.saveSettings("p1", {
    autonomy: "review",
    adapter: "codex",
    model: "codex/gpt-5",
    workerAdapter: "codex",
    workerModel: "codex/gpt-5",
    maxWorkers: 4,
  });
  await setWorker(f, "task_a", {
    adapter: "claude",
    model: "claude/opus",
    profileId: seededAccount("claude"),
  });
  const started = await delegate(f, "first", "task_a");
  const firstRun = String(started.result.result.runId);
  await f.db.rows(`update runs set status = 'failed', finished_at = now() where id = $1`, [firstRun]);

  const kept = await f.commands.execute({ type: "task.retry", payload: { runId: firstRun } } as any, "user");
  assert.equal(kept.ok, true);
  const keptRun = String(kept.result!.runId);
  const afterKeep = await f.db.one<Row>(`select adapter, model, profile_id, attempt from runs where id = $1`, [keptRun]);
  assert.deepEqual(afterKeep, {
    adapter: "claude",
    model: "claude/opus",
    profile_id: seededAccount("claude"),
    attempt: 2,
  });

  await f.db.rows(`update runs set status = 'failed', finished_at = now() where id = $1`, [keptRun]);
  await setWorker(f, "task_a", {
    adapter: "codex",
    model: "codex/gpt-5",
    profileId: seededAccount("codex"),
  });
  const changed = await f.commands.execute({ type: "task.retry", payload: { runId: keptRun } } as any, "user");
  assert.equal(changed.ok, true);
  const changedRun = String(changed.result!.runId);
  const afterChange = await f.db.one<Row>(`select adapter, model, profile_id, attempt from runs where id = $1`, [changedRun]);
  assert.deepEqual(afterChange, {
    adapter: "codex",
    model: "codex/gpt-5",
    profile_id: seededAccount("codex"),
    attempt: 3,
  });
  // The earlier runs keep what they started on.
  assert.equal((await f.db.one<Row>(`select adapter from runs where id = $1`, [firstRun]))?.adapter, "claude");
  assert.equal((await f.db.one<Row>(`select adapter from runs where id = $1`, [keptRun]))?.adapter, "claude");
});

test("the PM can set a ticket's harness for one delegation without changing project settings", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.service.saveSettings("p1", {
    autonomy: "review",
    adapter: "codex",
    model: "codex/gpt-5",
    workerAdapter: "codex",
    workerModel: "codex/gpt-5",
    maxWorkers: 4,
  });
  const started = await delegate(f, "pm-choice", "task_a", {
    adapter: "claude",
    model: "claude/sonnet",
    profileId: seededAccount("claude"),
  });
  assert.equal(started.result.ok, true);
  const run = await f.db.one<Row>(`select adapter, model, profile_id from runs where id = $1`, [
    String(started.result.result.runId),
  ]);
  assert.deepEqual(run, {
    adapter: "claude",
    model: "claude/sonnet",
    profile_id: seededAccount("claude"),
  });
  const task = await f.db.one<Row>(`select worker_adapter, worker_model, worker_profile_id from project_tasks where id = 'task_a'`);
  assert.deepEqual(task, {
    worker_adapter: "claude",
    worker_model: "claude/sonnet",
    worker_profile_id: seededAccount("claude"),
  });
  const settings = await f.service.settings("p1");
  assert.equal(settings.workerAdapter, "codex");
  assert.equal(settings.workerModel, "codex/gpt-5");
});

test("recording a choice does not start, approve or retry anything", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const result = await setWorker(f, "task_a", { adapter: "claude", model: "claude/opus" });
  assert.equal(result.ok, true);
  assert.equal((await f.db.rows<Row>(`select id from workstreams`)).length, 0);
  assert.equal((await f.db.rows<Row>(`select id from runs`)).length, 0);
  assert.equal((await f.db.rows<Row>(`select id from approvals`)).length, 0);
});
