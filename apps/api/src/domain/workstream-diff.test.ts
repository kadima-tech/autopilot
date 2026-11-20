import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import test from "node:test";
import Fastify from "fastify";
import { openMemoryDb } from "../db/testing";
import { registerRoutes } from "../routes";
import { CommandService } from "./commands";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

const run = promisify(execFile);

async function git(cwd: string, ...args: string[]) {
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

/**
 * A mirror with a branch, a merged base, and a second branch with no work.
 *
 * The workstream rows are written directly because the route reads only the
 * database and the mirror; no run or worker is involved.
 */
async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-workstream-diff-"));
  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await writeFile(path.join(source, "README.md"), "# base\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "base");
  const base = (await git(source, "rev-parse", "HEAD")).stdout.trim();

  await git(source, "checkout", "-q", "-b", "agent/change");
  await writeFile(path.join(source, "src.ts"), "export const answer = 42;\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "add answer");

  await git(source, "checkout", "-q", "-b", "agent/idle", "main");

  const remote = path.join(root, "remote.git");
  await git(root, "clone", "-q", "--bare", source, remote);
  const manager = new RepoManager(path.join(root, "data"));
  const mirror = await manager.ensureMirror("repo_1", remote);
  // A fast-forward merge: main now points at the branch. The old base is only
  // recoverable from the workstream's recorded fork point.
  await manager.fastForward(mirror, "refs/heads/agent/change", "main");

  const db = await openMemoryDb();
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, default_branch) values ('repo_1','proj_1','web',$1,'main')`,
    [mirror],
  );
  const add = async (id: string, branch: string, status: string, branchBase: string | null) => {
    await db.rows(
      `insert into workstreams (id, project_id, repo_id, title, status, branch, base_branch, workspace_mode, branch_base_sha)
       values ($1,'proj_1','repo_1',$1,$2,$3,'main','mirror',$4)`,
      [id, status, branch, branchBase],
    );
  };
  await add("ws_merged", "agent/change", "done", base);
  await add("ws_conflicted", "agent/change", "needs_action", base);
  await add("ws_idle", "agent/idle", "ready_to_merge", base);

  const store = new EventStore(db);
  const commands = new CommandService(db, store, manager, {} as never);
  commands.attachHub({ wake() {}, releaseWorkspaces() {}, cancelRun() {} } as never);
  const app = Fastify({ logger: false });
  const stub = {} as any;
  registerRoutes(app, {
    db,
    store: stub,
    commands: stub,
    repos: manager,
    updates: stub,
    changes: stub,
    terminals: stub,
    noteCaptures: stub,
    hub: stub,
  });
  t.after(async () => {
    await app.close();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });
  const get = async (id: string) =>
    (await app.inject({ method: "GET", url: `/api/workstreams/${id}/diff` })).json();
  return { db, get, commands, manager, mirror, base: await manager.revParse(mirror, "refs/heads/main") };
}

test("a new mirror branch records the base it left from", async (t) => {
  const f = await fixture(t);
  const created = await f.commands.execute({
    type: "task.create",
    payload: { projectId: "proj_1", repoId: "repo_1", title: "New work", adapter: "scripted" },
  } as never);
  assert.equal(created.ok, true, created.error);
  const workstreamId = (created.result as { workstreamId: string }).workstreamId;
  await f.commands.prepareWorkstream(workstreamId);
  await f.commands.preparationSettled();
  const row = await f.db.one<{ branch: string; branch_base_sha: string }>(
    `select branch, branch_base_sha from workstreams where id = $1`,
    [workstreamId],
  );
  assert.ok(row);
  assert.equal(row.branch_base_sha, f.base, "the fork point is the base the branch was created from");
  assert.equal(await f.manager.revParse(f.mirror, `refs/heads/${row.branch}`), f.base);
});

test("a merged workstream shows the work it was merged with, not an empty diff", async (t) => {
  const f = await fixture(t);
  const merged = await f.get("ws_merged");
  assert.equal(merged.state, "changed");
  assert.match(merged.patch, /\+export const answer = 42;/);
  assert.equal(merged.files, 1);
  assert.deepEqual(merged.numstat, [{ path: "src.ts", additions: 1, deletions: 0 }]);
  assert.equal(merged.base, "main");
  assert.equal(merged.head, "agent/change");

  const conflicted = await f.get("ws_conflicted");
  assert.equal(conflicted.state, "changed", "a conflicted workstream still shows its diff");
  assert.equal(conflicted.patch, merged.patch);
});

test("a workstream with genuinely no changes says so", async (t) => {
  const f = await fixture(t);
  const idle = await f.get("ws_idle");
  assert.equal(idle.state, "empty");
  assert.equal(idle.patch, "");
  assert.equal(idle.files, 0);
});

test("a merged workstream without its fork point is unavailable, not empty", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`update workstreams set branch_base_sha = null where id = 'ws_merged'`);
  const merged = await f.get("ws_merged");
  assert.equal(merged.state, "unavailable");
  assert.match(merged.note, /pre-merge base was not recorded/);
  assert.match(merged.note, /no linked change request/);
});
