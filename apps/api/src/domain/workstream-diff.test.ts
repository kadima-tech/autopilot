import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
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

/** A mirror whose main was fast-forwarded to a branch. */
async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-workstream-diff-"));
  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await writeFile(path.join(source, "README.md"), "# base\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "base");

  await git(source, "checkout", "-q", "-b", "agent/change");
  await writeFile(path.join(source, "src.ts"), "export const answer = 42;\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "add answer");


  const remote = path.join(root, "remote.git");
  await git(root, "clone", "-q", "--bare", source, remote);
  const manager = new RepoManager(path.join(root, "data"));
  const mirror = await manager.ensureMirror("repo_1", remote);
  await manager.fastForward(mirror, "refs/heads/agent/change", "main");

  const db = await openMemoryDb();
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, default_branch) values ('repo_1','proj_1','web',$1,'main')`,
    [mirror],
  );

  const store = new EventStore(db);
  const commands = new CommandService(db, store, manager, {} as never);
  commands.attachHub({ wake() {}, releaseWorkspaces() {}, cancelRun() {} } as never);
  t.after(async () => {
    await db.close();
    await rm(root, { recursive: true, force: true });
  });
  return { db, commands, manager, mirror, base: await manager.revParse(mirror, "refs/heads/main") };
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
