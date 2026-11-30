import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { CiWatch, ciObserver } from "./ci-observation";
import { EventStore } from "./store";
import { loadWorkstreamView } from "./views";

async function seeded(t: { after(fn: () => Promise<void>): void }) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('proj_1','P','p');
    insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_1','proj_1','app','/m','https://github.com/o/r.git');
    insert into workstreams (id, project_id, repo_id, title, branch, base_branch, status)
      values ('ws_1','proj_1','repo_1','W','agent/w','main','ready_for_review'), ('ws_2','proj_1','repo_1','Done','agent/d','main','done');
  `);
  const store = new EventStore(db);
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1','ws_1','T')`);
  await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ('run_1','task_1','ws_1','claude','queued')`);
  const ev = (type: string, payload: Record<string, unknown>) => ({ type, payload }) as never;
  await store.append("ws_1", [
    ev("workstream.created", { projectId: "proj_1", title: "W", branch: "agent/w", baseBranch: "main", repoId: "repo_1" }),
    ev("run.queued", { runId: "run_1", taskId: "task_1", adapter: "claude", model: "opus" }),
    ev("run.leased", { runId: "run_1", runtimeId: "rt_a", epoch: 1, branch: "agent/w", worktree: "" }),
    ev("run.started", { runId: "run_1", adapter: "claude", model: "opus" }),
    ev("git.commit", { runId: "run_1", sha: "c1", subject: "Change", branch: "agent/w" }),
    ev("run.completed", { runId: "run_1", summary: "done", branchDiffstat: { files: 1, additions: 1, deletions: 0 } }),
  ]);
  return { db, store };
}

const reading = (status: string | null, state = "ok") => ({ state, status, conclusion: status === "failed" ? "failure" : null, verifiedAt: "2026-11-23T10:00:00Z" });

test("a CI reading is recorded once when it changes, and the view presents it", async (t) => {
  const { db, store } = await seeded(t);
  const observe = ciObserver(db, store);
  const observed = async () => (await db.rows(`select payload from events where workstream_id = 'ws_1' and type = 'ci.observed' order by seq`)).length;

  await observe("ws_1", reading("running"));
  assert.equal(await observed(), 1);
  let view = await loadWorkstreamView(db, "ws_1");
  assert.equal(view?.ci?.status, "running");
  assert.equal(view?.presentation.state, "ci_running");

  await observe("ws_1", { ...reading("running"), verifiedAt: "2026-11-23T10:01:00Z" });
  assert.equal(await observed(), 1, "the same reading at a later time is not a new observation");

  await observe("ws_1", reading(null, "error"));
  assert.equal(await observed(), 1, "a failed read keeps the last known CI");
  assert.equal((await loadWorkstreamView(db, "ws_1"))?.presentation.state, "ci_running");

  await observe("ws_1", reading("failed"));
  assert.equal(await observed(), 2);
  view = await loadWorkstreamView(db, "ws_1");
  assert.deepEqual(view?.ci, reading("failed"));
  assert.equal(view?.presentation.state, "ci_failing");
  assert.equal(view?.presentation.label, "CI failing");
  assert.equal(view?.presentation.group, "ready");
  assert.equal(view?.presentation.active, true);
});

test("the CI watch reads open workstreams with a branch, not finished ones", async (t) => {
  const { db } = await seeded(t);
  const asked: string[][] = [];
  await new CiWatch(db, { summaries: async (ids: string[]) => (asked.push(ids), []) }, 0).tick();
  assert.deepEqual(asked, [["ws_1"]]);
});
