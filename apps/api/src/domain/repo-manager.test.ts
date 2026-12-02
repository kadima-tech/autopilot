import test from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { baseRefFor, forgeRefused, releasedRef, RepoManager } from "./repo-manager";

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

test("a mirror's git is bounded to fit a small control plane, and a diffstat needs no patch", async (t) => {
  const f = await cloneFixture(t);
  const mirror = await f.manager.ensureMirror("repo_test", f.remote);
  const config = async (key: string) => (await git(mirror, "config", "--get", key)).stdout.trim();
  assert.deepEqual(
    await Promise.all(
      ["pack.threads", "pack.windowMemory", "pack.deltaCacheSize", "core.packedGitLimit", "core.packedGitWindowSize", "core.deltaBaseCacheLimit"].map(config),
    ),
    ["1", "64m", "32m", "128m", "16m", "32m"],
  );

  const work = path.join(f.root, "work");
  await git(f.root, "clone", "-q", mirror, work);
  await writeFile(path.join(work, "README.md"), "# base\nmore\n");
  await writeFile(path.join(work, "new.txt"), "one\ntwo\n");
  await git(work, "add", "-A");
  await git(work, "commit", "-qm", "change");
  await git(work, "push", "-q", "origin", "HEAD:refs/heads/ws/change");
  const stat = { files: 2, additions: 3, deletions: 0 };
  assert.deepEqual(await f.manager.diffStat(mirror, "main", "ws/change"), stat);
  const { patch, ...counted } = await f.manager.diff(mirror, "main", "ws/change");
  assert.deepEqual(counted, stat);
  assert.match(patch, /\+more/);

  // The base moves on and is merged into the branch: the branch still changed only its own two files.
  const before = (await git(work, "rev-parse", "HEAD")).stdout.trim();
  await git(work, "checkout", "-q", "-b", "base", "origin/main");
  await writeFile(path.join(work, "theirs.txt"), "a\nb\nc\n");
  await git(work, "add", "-A");
  await git(work, "commit", "-qm", "base moved");
  await git(work, "push", "-q", "origin", "HEAD:refs/heads/main");
  await git(work, "checkout", "-q", before);
  await git(work, "merge", "-q", "--no-edit", "base");
  await git(work, "push", "-q", "origin", "HEAD:refs/heads/ws/change");
  assert.deepEqual(await f.manager.branchDiffStat(mirror, "main", "ws/change"), stat);
  assert.deepEqual(await f.manager.diffStat(mirror, before, "ws/change"), { files: 1, additions: 3, deletions: 0 });
});

async function cloneFixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-mirror-clone-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await writeFile(path.join(source, "README.md"), "# base\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "base");
  const remote = path.join(root, "remote.git");
  await git(root, "clone", "-q", "--bare", source, remote);
  const manager = new RepoManager(path.join(root, "data"));
  const reposDir = path.dirname(manager.mirrorPath("repo_test"));
  await mkdir(reposDir, { recursive: true });
  return { root, remote, manager, reposDir, target: manager.mirrorPath("repo_test") };
}

test("what an interrupted clone left at the mirror path is replaced by a clone", async (t) => {
  const f = await cloneFixture(t);
  await mkdir(path.join(f.target, "objects"), { recursive: true });
  await writeFile(path.join(f.target, "objects", "half-written.pack"), "junk");
  const stale = `${f.target}.partial-earlier`;
  await mkdir(stale);
  await writeFile(path.join(stale, "HEAD"), "junk");
  const other = path.join(f.reposDir, "repo_other.git");
  await mkdir(other);

  const mirror = await f.manager.ensureMirror("repo_test", f.remote);

  assert.equal(mirror, f.target);
  assert.equal(await f.manager.readFileAt(mirror, "main", "README.md"), "# base");
  assert.equal(existsSync(path.join(f.target, "objects", "half-written.pack")), false);
  assert.deepEqual((await readdir(f.reposDir)).sort(), ["repo_other.git", "repo_test.git"], "the stale partial is gone, another repository's directory is not");
});

test("a failed clone leaves neither a mirror nor a partial behind, and the next attempt succeeds", async (t) => {
  const f = await cloneFixture(t);

  await assert.rejects(f.manager.ensureMirror("repo_test", path.join(f.root, "missing.git")));
  assert.deepEqual(await readdir(f.reposDir), []);

  await f.manager.ensureMirror("repo_test", f.remote);
  assert.deepEqual(await readdir(f.reposDir), ["repo_test.git"]);
});

test("an existing mirror is kept, not cloned again", async (t) => {
  const f = await cloneFixture(t);
  const mirror = await f.manager.ensureMirror("repo_test", f.remote);
  await writeFile(path.join(mirror, "marker"), "kept");

  await f.manager.ensureMirror("repo_test", path.join(f.root, "missing.git"));

  assert.equal(existsSync(path.join(mirror, "marker")), true);
});

test("a mirror path outside the repos directory is never cleared", async (t) => {
  const f = await cloneFixture(t);
  const outside = path.join(f.root, "data", "elsewhere.git");
  await mkdir(outside, { recursive: true });
  await writeFile(path.join(outside, "keep.txt"), "not ours");

  await assert.rejects(f.manager.ensureMirror("../elsewhere", f.remote), /Refusing to clone outside/);

  assert.equal(existsSync(path.join(outside, "keep.txt")), true);
});

test("only a refusal by the forge counts as one", () => {
  for (const refused of [
    "remote: Repository not found.",
    "fatal: Authentication failed for 'https://forge.example/acme/app.git/'",
    "fatal: could not read Username for 'https://forge.example': terminal prompts disabled",
    "fatal: could not read Password for 'https://octo@forge.example': terminal prompts disabled",
    "git@forge.example: Permission denied (publickey).",
    "fatal: unable to access 'https://forge.example/acme/app.git/': The requested URL returned error: 403",
    "remote: HTTP Basic: Access denied",
  ]) assert.equal(forgeRefused(refused), true, refused);
  for (const local of [
    "fatal: destination path '/data/repos/repo_403.git' already exists and is not an empty directory.",
    "git clone did not finish within 30 minutes and was stopped; the remote may be unreachable or too slow",
    "fatal: could not create leading directories of '/data/repos/repo_1.git': Permission denied",
    "fatal: write error: No space left on device",
    "fatal: unable to access 'https://forge.example/acme/app.git/': Could not resolve host: forge.example",
  ]) assert.equal(forgeRefused(local), false, local);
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

test("releasing a finished workstream removes its checkout and keeps only its commit", async (t) => {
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
  await writeFile(path.join(home, "done.txt"), "committed work\n");
  const committed = await manager.commitAll(home, "Done");
  await writeFile(path.join(home, "unfinished.txt"), "work nobody committed\n");
  assert.deepEqual(await manager.checkedOutWorkstreams(), ["ws_1"]);

  const kept = await manager.releaseWorkstream(mirror, "ws_1");
  assert.equal(kept, committed?.sha, "the checkout's commit is what is kept");
  assert.equal(existsSync(path.dirname(home)), false);
  assert.deepEqual(await manager.checkedOutWorkstreams(), []);
  assert.equal((await manager.worktreeList(mirror)).some((entry) => entry.path.includes("ws_1")), false);
  assert.equal(await manager.revParse(mirror, releasedRef("ws_1")), kept, "the commit stays restorable");
  assert.equal(await manager.revParse(mirror, "refs/heads/ws/one"), kept, "uncommitted files are not committed onto the branch");

  // Releasing again is harmless, and a later run checks the branch out again.
  assert.equal(await manager.releaseWorkstream(mirror, "ws_1"), null);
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
  // The local clone is set up without the 300 ms limit: on a busy runner it alone can take longer.
  const mirror = await new RepoManager(path.join(root, "data")).ensureMirror("repo_local", source);
  await assert.rejects(manager.fetchBase(mirror, remote, "main"), /git fetch did not finish within 300 ms/);
});

async function remoteWith(root: string, defaultBranch: string) {
  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", defaultBranch, source);
  await writeFile(path.join(source, "README.md"), "# base\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "base");
  await git(source, "checkout", "-q", "-b", "feature");
  await writeFile(path.join(source, "feature.txt"), "from the branch\n");
  await git(source, "add", "-A");
  await git(source, "commit", "-qm", "feature");
  const remote = path.join(root, "remote.git");
  await git(root, "clone", "-q", "--bare", source, remote);
  return remote;
}

test("a main checkout is made when no mirror exists yet", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-main-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const remote = await remoteWith(root, "main");
  const manager = new RepoManager(path.join(root, "data"));
  const cwd = await manager.ensureMainCheckout("repo_a", manager.mirrorPath("repo_a"), remote, "main");
  assert.ok(existsSync(path.join(cwd, "README.md")));
});

test("a default branch the mirror lacks falls back instead of failing", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-main-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const remote = await remoteWith(root, "trunk");
  const manager = new RepoManager(path.join(root, "data"));
  const cwd = await manager.ensureMainCheckout("repo_b", manager.mirrorPath("repo_b"), remote, "main");
  assert.ok(existsSync(path.join(cwd, "README.md")));
});

test("a workstream checkout is made from the remote branch and keeps unmerged local work", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-home-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const remote = await remoteWith(root, "main");
  const manager = new RepoManager(path.join(root, "data"));
  const mirror = manager.mirrorPath("repo_c");
  const home = await manager.ensureHomeCheckout("ws_1", "repo_c", mirror, remote, "feature", "main");
  assert.ok(existsSync(path.join(home, "feature.txt")));
  // An existing checkout, with uncommitted work, is returned untouched.
  await writeFile(path.join(home, "wip.txt"), "unsaved\n");
  assert.equal(await manager.ensureHomeCheckout("ws_1", "repo_c", mirror, remote, "feature", "main"), home);
  assert.ok(existsSync(path.join(home, "wip.txt")));
});
