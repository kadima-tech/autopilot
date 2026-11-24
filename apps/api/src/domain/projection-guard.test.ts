import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { parseEvent } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { refreshWorkstream } from "./projector";
import { baselineRunStatuses, baselineWorkstreamState } from "./state-baseline";
import { EventStore } from "./store";

const SRC = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** Columns of `workstreams` only the projector writes. */
const PROJECTED = [
  "status",
  "stats",
  "version",
  "head_sha",
  "pr_status",
  "unpushed_runtime_id",
  "unpushed_sha",
  "unpushed_refused",
  "branch_base_sha",
  "repo_ready",
  "workspace_mode",
  "ci_status",
];

/** Writers allowed for now, by file and column. */
const EXCEPTIONS: Record<string, string[]> = {
  // Conductor adoption repairs an imported workstream's status and stats; its import event carries the same values.
  "domain/conductor.ts": ["status", "stats"],
  // The one-off rename of a retired status value.
  "db/schema.ts": ["status"],
  // A new workstream is not ready until prepared; its workstream.created event says the same, but is appended after the insert commits.
  "domain/commands.ts": ["repo_ready"],
};

function sourceFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) return sourceFiles(full);
    return name.endsWith(".ts") && !name.endsWith(".test.ts") ? [full] : [];
  });
}

test("only the projector writes projected workstream columns", () => {
  const offenders: string[] = [];
  for (const file of sourceFiles(SRC)) {
    const relative = path.relative(SRC, file);
    if (relative === "domain/projector.ts") continue;
    const text = readFileSync(file, "utf8");
    for (const match of text.matchAll(/update\s+workstreams\b[^`]*/gi)) {
      for (const column of PROJECTED) {
        if (EXCEPTIONS[relative]?.includes(column)) continue;
        if (new RegExp(`[\\s,]${column}\\s*=`).test(match[0])) offenders.push(`${relative}: ${column}`);
      }
    }
    for (const match of text.matchAll(/insert\s+into\s+workstreams\s*\(([^)]*)\)/gi)) {
      const columns = match[1]!.split(",").map((column) => column.trim());
      for (const column of PROJECTED) {
        if (column === "status" || EXCEPTIONS[relative]?.includes(column)) continue;
        if (columns.includes(column)) offenders.push(`${relative}: inserts ${column}`);
      }
    }
  }
  assert.deepEqual(offenders, [], "append an event and let the projector write these instead");
});

test("only the projector writes a run's status", () => {
  const offenders: string[] = [];
  for (const file of sourceFiles(SRC)) {
    const relative = path.relative(SRC, file);
    if (relative === "domain/projector.ts") continue;
    for (const match of readFileSync(file, "utf8").matchAll(/update\s+runs\b[^`]*/gi)) {
      const assignments = match[0].split(/\bwhere\b/i)[0]!;
      if (/[\s,]status\s*=/.test(assignments)) offenders.push(relative);
    }
  }
  assert.deepEqual(offenders, [], "append the run event and let the projector write the status");
});

test("a run's status follows its events", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const store = new EventStore(db);
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1', 'proj_1', 'W', 'ws/w')`);
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1', 'ws_1', 'T')`);
  for (const id of ["run_1", "run_2"]) {
    await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ($1, 'task_1', 'ws_1', 'scripted', 'queued')`, [id]);
  }
  const status = async (id = "run_1") => (await db.one<{ status: string }>(`select status from runs where id = $1`, [id]))?.status;
  const append = (type: string, payload: Record<string, unknown>) => store.append("ws_1", [parseEvent({ type, payload } as never)]);

  await append("run.queued", { runId: "run_1", taskId: "task_1", attempt: 1, adapter: "scripted", model: "" });
  await append("run.leased", { runId: "run_1", runtimeId: "rt", epoch: 1, branch: "ws/w", worktree: "" });
  assert.equal(await status(), "leased");
  await append("run.started", { runId: "run_1", adapter: "scripted", model: "" });
  assert.equal(await status(), "running");
  await append("run.interrupted", { runId: "run_1", reason: "restart", leaseKept: true });
  assert.equal(await status(), "running", "the worker that kept the lease may carry on");
  await append("run.interrupted", { runId: "run_1", reason: "lease expired" });
  assert.equal(await status(), "recovering");
  await append("run.resumed", { runId: "run_1", runtimeId: "rt", epoch: 2 });
  assert.equal(await status(), "leased");
  await append("run.stop.requested", { runId: "run_1" });
  assert.equal(await status(), "cancelled", "a stop request ends the run before the worker reports");
  await append("run.cancelled", { runId: "run_1", reason: "steered" });
  assert.equal(await status(), "cancelled");

  await append("run.queued", { runId: "run_2", taskId: "task_1", attempt: 2, adapter: "scripted", model: "" });
  await append("run.paused", { runId: "run_2", reason: "limit", limit: "5-hour limit", autoContinue: true });
  await append("run.continued", { runId: "run_2", nextRunId: "run_3" });
  assert.equal(await status("run_2"), "paused", "a continued pause stays paused in the table");
});

test("the run baseline keeps a stored status its events do not reproduce, once", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const store = new EventStore(db);
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1', 'proj_1', 'W', 'ws/w')`);
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1', 'ws_1', 'T')`);
  await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ('run_1', 'task_1', 'ws_1', 'scripted', 'queued')`);
  await store.appendRaw("ws_1", [
    parseEvent({ type: "run.queued", payload: { runId: "run_1", taskId: "task_1", attempt: 1, adapter: "scripted", model: "" } }),
    parseEvent({ type: "run.started", payload: { runId: "run_1", adapter: "scripted", model: "" } }),
  ]);
  await db.rows(`update runs set status = 'stalled' where id = 'run_1'`);

  assert.equal(await baselineRunStatuses(db, store), 1);
  await refreshWorkstream(db, "ws_1");
  assert.equal((await db.one<{ status: string }>(`select status from runs where id = 'run_1'`))?.status, "stalled");
  assert.equal(await baselineRunStatuses(db, store), 0, "once per database");
});

test("the baseline records directly written state once, and a rebuild reproduces it", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const store = new EventStore(db);
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  await db.rows(`insert into runtimes (id, name) values ('rt_mac', 'Mac')`).catch(() => undefined);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1', 'proj_1', 'W', 'ws/w')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_2', 'proj_1', 'Untouched', 'ws/u')`);
  await store.append("ws_1", [parseEvent({ type: "workstream.archived", payload: {} })]);
  await db.rows(
    `update workstreams set head_sha = 'abc', pr_status = '{"url":"https://forge/pr/7","number":7,"provider":"github","state":"open"}'::jsonb,
            unpushed_runtime_id = 'rt_mac', unpushed_sha = 'def', unpushed_refused = 'workflow_scope',
            branch_base_sha = 'base1', repo_ready = true, workspace_mode = 'forge'
      where id = 'ws_1'`,
  );
  const columns = `head_sha, pr_status, unpushed_runtime_id, unpushed_sha, unpushed_refused, branch_base_sha, repo_ready, workspace_mode, pr_url, pr_number`;
  const before = await db.one(`select ${columns} from workstreams where id = 'ws_1'`);

  assert.equal(await baselineWorkstreamState(db, store), 2);
  await db.rows(
    `update workstreams set head_sha = null, pr_status = null, unpushed_runtime_id = null, unpushed_sha = null,
            unpushed_refused = null, branch_base_sha = null, repo_ready = false, workspace_mode = null, pr_url = null, pr_number = null`,
  );
  await refreshWorkstream(db, "ws_1");
  assert.deepEqual(await db.one(`select ${columns} from workstreams where id = 'ws_1'`), {
    ...before,
    pr_url: "https://forge/pr/7",
    pr_number: 7,
  });
  assert.equal(await baselineWorkstreamState(db, store), 0, "once per database");
});

test("the projected workspace follows the events that change it", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const store = new EventStore(db);
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1', 'proj_1', 'W', 'ws/w')`);
  const row = () =>
    db.one<Record<string, unknown>>(`select head_sha, pr_status->>'state' as pr_state, repo_ready, workspace_mode, branch_base_sha, unpushed_sha, unpushed_refused from workstreams where id = 'ws_1'`);
  const chosen = (mode: "mirror" | "forge") =>
    store.appendIf("ws_1", [parseEvent({ type: "workstream.workspace.chosen", payload: { mode } })], "system", async (tx) => {
      const current = await tx.one<{ workspace_mode: string | null }>(`select workspace_mode from workstreams where id = 'ws_1'`);
      return current?.workspace_mode == null;
    });

  await store.append("ws_1", [
    parseEvent({ type: "workstream.created", payload: { projectId: "proj_1", title: "W", branch: "ws/w", baseBranch: "main", repoId: "repo_1" } }),
  ]);
  assert.equal((await row())?.repo_ready, false);
  assert.ok(await chosen("mirror"));
  assert.equal(await chosen("forge"), null, "the first claim's mode holds");
  await store.append("ws_1", [parseEvent({ type: "workstream.workspace.failed", payload: { error: "clone failed" } })]);
  assert.equal((await row())?.workspace_mode, null, "a failed preparation lets the next claim choose again");
  assert.ok(await chosen("mirror"));
  await store.append("ws_1", [parseEvent({ type: "workstream.workspace.prepared", payload: { branchBaseSha: "fork1" } })]);
  await store.append("ws_1", [
    parseEvent({ type: "git.pushed", payload: { sha: "head1" } }),
    parseEvent({ type: "change.observed", payload: { status: { state: "open", url: "https://forge/pr/1", number: 1, provider: "github" } } }),
    parseEvent({ type: "workstream.unpushed.held", payload: { runtimeId: "rt_mac", runtimeName: "Mac", sha: "head2", refused: { kind: "rule" } } }),
  ]);
  assert.deepEqual(await row(), {
    head_sha: "head1",
    pr_state: "open",
    repo_ready: true,
    workspace_mode: "mirror",
    branch_base_sha: "fork1",
    unpushed_sha: "head2",
    unpushed_refused: "rule",
  });
  await store.append("ws_1", [parseEvent({ type: "workstream.unpushed.held", payload: { runtimeId: "rt_mac", runtimeName: "Mac", sha: "head2" } })]);
  assert.equal((await row())?.unpushed_refused, null, "a retry lifts the refusal");
  await store.append("ws_1", [parseEvent({ type: "workstream.unpushed.cleared", payload: { reason: "pushed" } })]);
  assert.equal((await row())?.unpushed_sha, null);
});
