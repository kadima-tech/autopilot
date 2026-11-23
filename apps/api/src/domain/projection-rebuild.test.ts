import assert from "node:assert/strict";
import test from "node:test";
import { parseEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import { rebuildAllWorkstreams } from "./projector";
import { baselineRunStatuses, baselineWorkstreamState } from "./state-baseline";
import { EventStore } from "./store";

type Row = Record<string, any>;

const ev = (type: string, payload: Record<string, unknown>) => parseEvent({ type, payload } as any);

async function seedRows(db: Db) {
  await db.exec(`
    insert into projects (id, name, slug) values ('proj_1', 'P', 'p');
    insert into runtimes (id, name, token) values ('rt_a', 'Mac Studio', 'x'), ('rt_b', 'MacBook', 'y');
    insert into workstreams (id, project_id, title, branch, base_branch) values
      ('ws_forge', 'proj_1', 'Forge work', 'agent/forge', 'main'),
      ('ws_legacy', 'proj_1', 'Legacy work', 'agent/legacy', 'main');
    insert into tasks (id, workstream_id, title) values ('task_f', 'ws_forge', 'F'), ('task_l', 'ws_legacy', 'L');
  `);
  for (const [id, ws, task] of [
    ["run_1", "ws_forge", "task_f"],
    ["run_2", "ws_forge", "task_f"],
    ["run_3", "ws_forge", "task_f"],
    ["run_4", "ws_forge", "task_f"],
    ["run_5", "ws_forge", "task_f"],
    ["run_l1", "ws_legacy", "task_l"],
    ["run_l2", "ws_legacy", "task_l"],
  ]) {
    await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ($1, $2, $3, 'claude', 'queued')`, [id, task, ws]);
  }
}

/** A forge workstream through a run that completes, one paused and continued, one interrupted and stopped, and one that fails. */
async function forgeLifecycle(store: EventStore) {
  const run = (id: string) => [
    ev("run.queued", { runId: id, taskId: "task_f", adapter: "claude", model: "opus" }),
    ev("run.leased", { runId: id, runtimeId: "rt_a", epoch: 1, branch: "agent/forge", worktree: "" }),
    ev("run.started", { runId: id, adapter: "claude", model: "opus" }),
  ];
  await store.append("ws_forge", [
    ev("workstream.created", { projectId: "proj_1", title: "Forge work", branch: "agent/forge", baseBranch: "main", repoId: "repo_1" }),
  ]);
  await store.append("ws_forge", [ev("workstream.workspace.chosen", { mode: "forge" })]);
  await store.append("ws_forge", run("run_1"));
  await store.append("ws_forge", [ev("workstream.workspace.prepared", { branchBaseSha: "base000" })]);
  await store.append("ws_forge", [
    ev("run.progress", { runId: "run_1", message: "editing", step: 2, total: 5 }),
    ev("file.changed", { runId: "run_1", path: "src/a.ts", additions: 4, deletions: 1 }),
    ev("git.commit", { runId: "run_1", sha: "c1", subject: "Change a", branch: "agent/forge" }),
    ev("test.result", { runId: "run_1", name: "unit", status: "passed" }),
    ev("git.pushed", { runId: "run_1", sha: "c1" }),
    ev("change.opened", { provider: "github", number: 7, url: "https://forge/pr/7", head: "agent/forge", base: "main" }),
    ev("change.observed", { status: { state: "open", checks: "pending", url: "https://forge/pr/7", number: 7 } }),
    ev("ci.observed", { state: "ok", status: "running", conclusion: null, verifiedAt: "2026-11-23T10:00:00Z" }),
    ev("run.completed", { runId: "run_1", summary: "done", branchDiffstat: { files: 1, additions: 4, deletions: 1 } }),
  ]);
  await store.append("ws_forge", run("run_2"));
  await store.append("ws_forge", [
    ev("run.paused", { runId: "run_2", limit: "5-hour limit", autoContinue: false }),
    ev("run.continued", { runId: "run_2", nextRunId: "run_3" }),
  ]);
  await store.append("ws_forge", run("run_3"));
  await store.append("ws_forge", [
    ev("run.interrupted", { runId: "run_3", reason: "the worker restarted", leaseKept: true }),
    ev("run.resumed", { runId: "run_3", runtimeId: "rt_a" }),
    ev("git.commit", { runId: "run_3", sha: "c2", subject: "Change b", branch: "agent/forge" }),
    ev("workstream.unpushed.held", { runtimeId: "rt_a", runtimeName: "Mac Studio", sha: "c2" }),
    ev("run.stop.requested", { runId: "run_3" }),
  ]);
  await store.append("ws_forge", [
    ev("workstream.unpushed.cleared", { reason: "pushed", runtimeName: "Mac Studio", sha: "c2" }),
    ev("git.pushed", { sha: "c2" }),
    ev("change.observed", { status: { state: "open", checks: "passed", url: "https://forge/pr/7", number: 7 } }),
    ev("ci.observed", { state: "ok", status: "failed", conclusion: "failure", verifiedAt: "2026-11-23T10:05:00Z" }),
  ]);
  await store.append("ws_forge", run("run_4"));
  await store.append("ws_forge", [
    ev("approval.requested", { approvalId: "apv_1", runId: "run_4", action: "tool", title: "Run pnpm install" }),
    ev("approval.resolved", { approvalId: "apv_1", decision: "approved" }),
    ev("git.commit", { runId: "run_4", sha: "c3", subject: "Change c", branch: "agent/forge" }),
    ev("workstream.unpushed.held", { runtimeId: "rt_a", runtimeName: "Mac Studio", sha: "c3", refused: { kind: "workflow_scope" } }),
    ev("run.failed", { runId: "run_4", error: "push refused" }),
  ]);
  await store.append("ws_forge", [
    ev("run.queued", { runId: "run_5", taskId: "task_f", adapter: "claude", model: "opus" }),
  ]);
}

/** A workstream whose state was written directly before Phase 2, baselined, then carried on through events. */
async function legacyBaselined(db: Db, store: EventStore) {
  await store.appendRaw("ws_legacy", [
    ev("run.queued", { runId: "run_l1", taskId: "task_l", adapter: "claude", model: "opus" }),
    ev("run.leased", { runId: "run_l1", runtimeId: "rt_b", epoch: 1, branch: "agent/legacy", worktree: "/w" }),
  ]);
  // What code wrote directly before the projector owned these columns.
  await db.rows(
    `update workstreams set head_sha = 'old1', pr_status = '{"state":"merged"}'::jsonb, unpushed_runtime_id = 'rt_b',
            unpushed_sha = 'old2', unpushed_refused = null, branch_base_sha = 'oldbase', repo_ready = true, workspace_mode = 'mirror'
      where id = 'ws_legacy'`,
  );
  await db.rows(`update runs set status = 'failed' where id = 'run_l1'`);
  assert.equal(await baselineWorkstreamState(db, store), 2);
  assert.equal(await baselineRunStatuses(db, store), 1, "run_l1's events say leased; its stored status said failed");
  await rebuildAllWorkstreams(db);
  await store.append("ws_legacy", [
    ev("run.queued", { runId: "run_l2", taskId: "task_l", adapter: "claude", model: "opus" }),
    ev("run.leased", { runId: "run_l2", runtimeId: "rt_b", epoch: 1, branch: "agent/legacy", worktree: "/w" }),
    ev("run.started", { runId: "run_l2", adapter: "claude", model: "opus" }),
    ev("git.pushed", { runId: "run_l2", sha: "new1" }),
    ev("run.completed", { runId: "run_l2", summary: "done" }),
  ]);
}

const json = (value: unknown) => (typeof value === "string" ? JSON.parse(value) : value);

/** Every column the projector writes, and the attention it derives. */
async function projected(db: Db) {
  const workstreams = await db.rows<Row>(
    `select id, status, stats, pr_url, pr_number, pr_provider, archived, version, head_sha, pr_status,
            unpushed_runtime_id, unpushed_sha, unpushed_refused, branch_base_sha, repo_ready, workspace_mode, ci_status
       from workstreams order by id`,
  );
  const runs = await db.rows<Row>(`select id, status from runs order by id`);
  const attention = await db.rows<Row>(
    `select workstream_id, run_id, dedupe_key, kind, severity, title, detail, action, approval_id from attention_items order by dedupe_key`,
  );
  return {
    workstreams: workstreams.map((row): Row => ({ ...row, stats: json(row.stats), pr_status: json(row.pr_status), ci_status: json(row.ci_status), version: Number(row.version) })),
    runs,
    attention,
  };
}

async function wipeProjections(db: Db) {
  await db.rows(
    `update workstreams set status = 'queued', stats = '{}'::jsonb, pr_url = null, pr_number = null, pr_provider = null,
            archived = false, version = 0, head_sha = null, pr_status = null, unpushed_runtime_id = null, unpushed_sha = null,
            unpushed_refused = null, branch_base_sha = null, repo_ready = false, workspace_mode = null, ci_status = null`,
  );
  await db.rows(`update runs set status = 'wiped'`);
  await db.rows(`delete from attention_items`);
}

test("the event log alone reproduces every projected column, run status and attention", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seedRows(db);
  const store = new EventStore(db);
  await legacyBaselined(db, store);
  await forgeLifecycle(store);

  const live = await projected(db);
  await wipeProjections(db);
  assert.notDeepEqual(await projected(db), live, "the wipe cleared what the projector writes");
  assert.equal(await rebuildAllWorkstreams(db), 2);
  assert.deepEqual(await projected(db), live);

  const forge = live.workstreams.find((row) => row.id === "ws_forge")!;
  assert.equal(forge.head_sha, "c2");
  assert.equal(forge.workspace_mode, "forge");
  assert.deepEqual(json(forge.ci_status), { state: "ok", status: "failed", conclusion: "failure", verifiedAt: "2026-11-23T10:05:00Z" });
  assert.equal(forge.branch_base_sha, "base000");
  assert.equal(forge.repo_ready, true);
  assert.equal(forge.unpushed_sha, "c3");
  assert.equal(forge.unpushed_refused, "workflow_scope");
  assert.equal(forge.pr_status.checks, "passed");
  assert.equal(forge.pr_number, 7);
  const legacy = live.workstreams.find((row) => row.id === "ws_legacy")!;
  assert.equal(legacy.head_sha, "new1", "an event after the baseline moves the head");
  assert.equal(legacy.unpushed_sha, "old2", "the baseline keeps what was written directly");
  assert.equal(legacy.workspace_mode, "mirror");
  const status = Object.fromEntries(live.runs.map((run) => [run.id, run.status]));
  assert.deepEqual(status, {
    run_1: "completed",
    run_2: "paused",
    run_3: "cancelled",
    run_4: "failed",
    run_5: "queued",
    run_l1: "failed",
    run_l2: "completed",
  });
});
