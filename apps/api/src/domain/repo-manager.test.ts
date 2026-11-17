import test from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { baseRefFor, RepoManager } from "./repo-manager";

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

test("a remote repository bases new work on the fetched origin ref", () => {
  assert.equal(baseRefFor("https://github.com/acme/notes.git", "main"), "refs/remotes/origin/main");
});

test("the configured default branch is used, not a hard-coded main", () => {
  assert.equal(baseRefFor("git@example.com:acme/notes.git", "trunk"), "refs/remotes/origin/trunk");
});

test("a local mirror with no remote bases new work on its own branch", () => {
  assert.equal(baseRefFor(null, "main"), "refs/heads/main");
  assert.equal(baseRefFor("", "main"), "refs/heads/main");
  assert.equal(baseRefFor(undefined, "main"), "refs/heads/main");
});

test("a bare mirror is configured so fetch origin <base> updates origin/<base>", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-mirror-fetch-"));
  t.after(() => rm(root, { recursive: true, force: true }));

  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await writeFile(path.join(source, "README.md"), "# base\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "base");
  const remote = path.join(root, "remote.git");
  await git(root, "clone", "-q", "--bare", source, remote);

  const manager = new RepoManager(path.join(root, "data"));
  const mirror = await manager.ensureMirror("repo_test", remote);
  const { stdout } = await git(mirror, "config", "--get", "remote.origin.fetch");
  assert.equal(stdout.trim(), "+refs/heads/*:refs/remotes/origin/*");
  const gc = await git(mirror, "config", "--get", "gc.auto");
  assert.equal(gc.stdout.trim(), "0", "auto-gc stays in the platform, not the sandboxed agent");
});

test("a branch that merged the base is mergeable; an unreadable head is unknown with git's reason", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-mirror-merge-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const work = path.join(root, "work");
  await git(root, "init", "-q", "-b", "main", work);
  await writeFile(path.join(work, "a.txt"), "base\n");
  await git(work, "add", "-A");
  await git(work, "commit", "-qm", "base");
  const remote = path.join(root, "remote.git");
  await git(root, "clone", "-q", "--bare", work, remote);
  const manager = new RepoManager(path.join(root, "data"));
  const mirror = await manager.ensureMirror("repo_merge", remote);

  await git(work, "checkout", "-q", "-b", "feature");
  await writeFile(path.join(work, "a.txt"), "feature\n");
  await git(work, "commit", "-qam", "feature");
  await git(work, "checkout", "-q", "main");
  await writeFile(path.join(work, "a.txt"), "main\n");
  await git(work, "commit", "-qam", "main");
  await git(work, "push", "-q", remote, "main");
  const base = await manager.fetchBase(mirror, remote, "main");
  await git(work, "push", "-q", mirror, "feature:refs/heads/feature");
  assert.equal((await manager.checkMerge(mirror, base.ref, "feature")).conflict, true);

  await git(work, "checkout", "-q", "feature");
  await git(work, "merge", "-q", "--no-commit", "main").catch(() => undefined);
  await writeFile(path.join(work, "a.txt"), "resolved\n");
  await git(work, "commit", "-qam", "merge main");
  await git(work, "push", "-q", "-f", mirror, "feature:refs/heads/feature");
  assert.equal((await manager.checkMerge(mirror, base.ref, "feature")).conflict, false);

  const unknown = await manager.checkMerge(mirror, base.ref, "refs/heads/missing");
  assert.equal(unknown.conflict, null);
  assert.ok(unknown.detail, "git's reason is reported");
});

test("releasing an archived workstream removes its checkout and keeps its leftovers on the branch", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-mirror-release-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await writeFile(path.join(source, "README.md"), "# base\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "base");

  const manager = new RepoManager(path.join(root, "data"));
  const mirror = await manager.ensureMirror("repo_test", source);
  const home = manager.homePath("ws_1");
  await manager.createBranch(mirror, "ws/one", "refs/heads/main");
  assert.equal(existsSync(home), false, "creating the branch checks nothing out");
  await manager.resetTo(mirror, home, "ws/one");
  await writeFile(path.join(home, "unfinished.txt"), "work nobody committed\n");

  const kept = await manager.releaseWorkstream(mirror, "ws_1", "ws/one", "Archived: One");
  assert.ok(kept, "the uncommitted work is committed before the checkout goes");
  assert.equal(existsSync(path.dirname(home)), false);
  assert.equal((await manager.worktreeList(mirror)).some((entry) => entry.path.includes("ws_1")), false);
  assert.equal(await manager.revParse(mirror, "refs/heads/ws/one"), kept);
  assert.equal(await manager.readFileAt(mirror, "ws/one", "unfinished.txt"), "work nobody committed");

  // Releasing again is harmless, and a restored workstream's next run checks the branch out again.
  assert.equal(await manager.releaseWorkstream(mirror, "ws_1", "ws/one", "Archived: One"), null);
  await manager.resetTo(mirror, home, "ws/one");
  assert.equal(await manager.currentSha(home), kept);
});

test("a clone or fetch that hangs is stopped with a clear error", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-mirror-timeout-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  // A transport that never answers, without touching the network.
  const hang = path.join(root, "hang.sh");
  await writeFile(hang, "#!/bin/sh\nexec sleep 5 2>/dev/null\n", { mode: 0o755 });
  const previous = { command: process.env.GIT_SSH_COMMAND, variant: process.env.GIT_SSH_VARIANT };
  process.env.GIT_SSH_COMMAND = hang;
  process.env.GIT_SSH_VARIANT = "ssh";
  t.after(() => {
    if (previous.command === undefined) delete process.env.GIT_SSH_COMMAND;
    else process.env.GIT_SSH_COMMAND = previous.command;
    if (previous.variant === undefined) delete process.env.GIT_SSH_VARIANT;
    else process.env.GIT_SSH_VARIANT = previous.variant;
  });

  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await git(source, "commit", "-q", "--allow-empty", "-m", "base");
  const manager = new RepoManager(path.join(root, "data"), 300);
  const remote = "ssh://git@host.invalid/acme/app.git";

  await assert.rejects(
    manager.ensureMirror("repo_hang", remote),
    /git clone did not finish within 300 ms and was stopped; the remote may be unreachable or too slow/,
  );
  const mirror = await manager.ensureMirror("repo_local", source);
  await assert.rejects(manager.fetchBase(mirror, remote, "main"), /git fetch did not finish within 300 ms/);
});
