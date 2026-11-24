import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { loadWorkstreamState, runKickoffBrief, workstreamBrief } from "./workstream-brief";
import { openMemoryDb } from "../db/testing";

const ev = (type: string, payload: Record<string, unknown>) => ({ type, payload }) as never;
const run = (id: string) => [
  ev("run.queued", { runId: id, taskId: "task_1", adapter: "claude", model: "opus" }),
  ev("run.leased", { runId: id, runtimeId: "rt_a", epoch: 1, branch: "agent/w", worktree: "" }),
  ev("run.started", { runId: id, adapter: "claude", model: "opus" }),
];

async function seeded(t: { after(fn: () => Promise<void>): void }) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('proj_1','P','p');
    insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_1','proj_1','app','/m','https://github.com/o/r.git');
    insert into runtimes (id, name, token) values ('rt_a','Mac Studio','x');
    insert into workstreams (id, project_id, repo_id, title, branch, base_branch, status)
      values ('ws_1','proj_1','repo_1','W','agent/w','main','queued');
    insert into tasks (id, workstream_id, title) values ('task_1','ws_1','T');
    insert into runs (id, task_id, workstream_id, adapter, status) values
      ('run_1','task_1','ws_1','claude','queued'), ('run_2','task_1','ws_1','claude','queued');
  `);
  const store = new EventStore(db);
  await store.append("ws_1", [
    ev("workstream.created", { projectId: "proj_1", title: "W", branch: "agent/w", baseBranch: "main", repoId: "repo_1" }),
    ...run("run_1"),
  ]);
  return { db, store };
}

test("a first run that is still working has no state to report, only the tool", async (t) => {
  const { db } = await seeded(t);
  const state = await loadWorkstreamState(db, "ws_1", "run_1");
  assert.equal(state?.presentation.state, "working");
  assert.equal(state?.previousRun, null);
  assert.equal(workstreamBrief(state!, { statusTool: false }), "");
  assert.match(workstreamBrief(state!, { statusTool: true }), /run `autopilot status`/);
});

test("a follow-up run is briefed from the projection: pushed, pull request, CI failing", async (t) => {
  const { db, store } = await seeded(t);
  await store.append("ws_1", [
    ev("git.commit", { runId: "run_1", sha: "c1aaaaaaa", subject: "Change", branch: "agent/w" }),
    ev("git.pushed", { runId: "run_1", sha: "c1aaaaaaa" }),
    ev("change.opened", { provider: "github", number: 7, url: "https://github.com/o/r/pull/7", head: "agent/w", base: "main" }),
    ev("change.observed", {
      status: { provider: "github", number: 7, url: "https://github.com/o/r/pull/7", state: "open", merged: false, mergeable: true, mergeableState: "clean", headBranch: "agent/w", headSha: "c1aaaaaaa", baseSha: null, mergeCommitSha: null },
    }),
    ev("ci.observed", { state: "ok", status: "failed", conclusion: "failure", verifiedAt: "2026-11-24T10:00:00Z" }),
    ev("run.completed", { runId: "run_1", summary: "done", branchDiffstat: { files: 1, additions: 1, deletions: 0 } }),
    ...run("run_2"),
  ]);
  const brief = await runKickoffBrief(db, "ws_1", "run_2", { statusTool: true });
  assert.equal(
    brief,
    [
      "",
      "",
      "## Where this work stands (recorded by the platform)",
      "- The previous run completed.",
      "- State: Working.",
      "- The forge has the branch agent/w at c1aaaaa.",
      "- Pull request: https://github.com/o/r/pull/7 (ready).",
      "- CI: failed (failure).",
      "Describe the state as this says it is: do not report work as pushed or a pull request as open unless it says so.",
      "Check before you claim: run `autopilot status` to read this state again at any point (pushed commits, pull request, CI, what waits on the user).",
    ].join("\n"),
  );
});

test("commits held on one computer and a refused push are named with the fix; a failed run says why", async (t) => {
  const { db, store } = await seeded(t);
  await store.append("ws_1", [
    ev("git.commit", { runId: "run_1", sha: "b660349714656cd1", subject: "Change", branch: "agent/w" }),
    ev("workstream.unpushed.held", { runtimeId: "rt_a", runtimeName: "Mac Studio", sha: "b660349714656cd1", refused: { kind: "workflow_scope" } }),
    ev("run.failed", { runId: "run_1", error: "The work is committed on Mac Studio but was not pushed." }),
  ]);
  await db.rows(`update runs set status = 'failed', error = 'The work is committed on Mac Studio but was not pushed.' where id = 'run_1'`);
  const state = await loadWorkstreamState(db, "ws_1", "run_2");
  await db.rows(`delete from runs where id = 'run_2'`);
  assert.equal((await loadWorkstreamState(db, "ws_1"))?.presentation.stopped, true, "with the failed run the latest, the stopped banner shows");
  const brief = workstreamBrief(state!, { statusTool: false });
  assert.match(brief, /- The previous run failed: The work is committed on Mac Studio but was not pushed\.\n/);
  assert.match(brief, /- Commits \(b660349\) exist only on Mac Studio; the forge does not have them\.\n/);
  assert.match(brief, /- The forge refused them, and will again until this is fixed: .*`workflow` scope/);
  assert.match(brief, /- No pull request is open yet\./);
  assert.doesNotMatch(brief, /autopilot status/);
});

test("autopilot status answers only the live run's own workstream", async (t) => {
  const { db, store } = await seeded(t);
  await db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token) values ('lease_1','run_1','rt_a',1, now() + interval '1 hour','run-token')`,
  );
  await db.rows(`update runs set status = 'running' where id = 'run_1'`);
  const commands = new CommandService(db, store, new RepoManager(path.join(os.tmpdir(), "autopilot-status-tool")), {} as AppUpdater);

  const answered = await commands.workstreamStatusTool({ token: "run-token" });
  assert.equal(answered.ok, true, answered.error);
  const result = answered.result as { state: { workstreamId: string; presentation: { state: string } }; lines: string[] };
  assert.equal(result.state.workstreamId, "ws_1");
  assert.equal(result.state.presentation.state, "working");
  assert.ok(result.lines.includes("State: Working."));

  assert.equal((await commands.workstreamStatusTool({ token: "someone-else" })).ok, false);
  assert.equal((await commands.workstreamStatusTool({})).ok, false);
  await db.rows(`update runs set status = 'completed' where id = 'run_1'`);
  const late = await commands.workstreamStatusTool({ token: "run-token" });
  assert.equal(late.ok, false);
  assert.match(late.error ?? "", /already finished/);
});
