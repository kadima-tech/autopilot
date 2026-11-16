import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { finalizeRun, writableGitDirs } from "./adapters/shared";
import type { AdapterContext } from "./adapters/types";

const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "Test",
  GIT_AUTHOR_EMAIL: "test@localhost",
  GIT_COMMITTER_NAME: "Test",
  GIT_COMMITTER_EMAIL: "test@localhost",
};

function git(cwd: string, args: string[]): string {
  return execFileSync("git", args, { cwd, env: GIT_ENV, encoding: "utf8", stdio: "pipe" });
}

interface ConflictedRepo {
  root: string;
  work: string;
  featureHead: string;
  baseHead: string;
}

/**
 * Build the real shape of the bug: a feature branch and a base branch that
 * changed the same lines, with the feature checked out in its own worktree.
 */
function conflictedRepo(): ConflictedRepo {
  const root = mkdtempSync(path.join(tmpdir(), "autopilot-merge-conflict-"));
  const seed = path.join(root, "seed");
  git(root, ["init", "-q", "-b", "main", seed]);
  writeFileSync(path.join(seed, "app.txt"), "base\n");
  writeFileSync(path.join(seed, "keep.txt"), "untouched\n");
  git(seed, ["add", "-A"]);
  git(seed, ["commit", "-qm", "base"]);

  const remote = path.join(root, "remote.git");
  git(root, ["clone", "-q", "--bare", seed, remote]);

  // A normal clone, like the mirror's consumers expect: origin/* exist and the
  // fetch refspec is configured.
  const work = path.join(root, "work");
  git(root, ["clone", "-q", remote, work]);
  git(work, ["checkout", "-q", "-b", "feature"]);
  writeFileSync(path.join(work, "app.txt"), "feature\n");
  git(work, ["add", "-A"]);
  git(work, ["commit", "-qm", "feature"]);
  git(work, ["push", "-q", "-u", "origin", "feature"]);

  git(work, ["checkout", "-q", "main"]);
  writeFileSync(path.join(work, "app.txt"), "base changed\n");
  git(work, ["add", "-A"]);
  git(work, ["commit", "-qm", "advance base"]);
  git(work, ["push", "-q", "origin", "main"]);
  const baseHead = git(work, ["rev-parse", "HEAD"]).trim();

  git(work, ["checkout", "-q", "feature"]);
  git(work, ["fetch", "-q", "origin", "main"]);
  const featureHead = git(work, ["rev-parse", "HEAD"]).trim();

  let conflicted = false;
  try {
    git(work, ["merge", "--no-ff", "--no-commit", "origin/main"]);
  } catch {
    conflicted = true;
  }
  assert.equal(conflicted, true, "the fixture must produce a real conflict");
  return { root, work, featureHead, baseHead };
}

function context(work: string, emit: AdapterContext["emit"]): AdapterContext {
  return {
    runId: "run_merge_test",
    workspaceKind: "git-worktree",
    prompt: { system: "", task: "", combined: "" },
    worktree: work,
    branch: "feature",
    baseBranch: "main",
    model: "test/model",
    profile: null,
    task: { title: "Resolve merge conflict", objective: "Merge the latest main.", risk: "low" },
    emit,
    signal: new AbortController().signal,
    log: () => {},
  };
}

test("a resolved conflict becomes a real two-parent merge commit and clears the conflict", async () => {
  const repo = conflictedRepo();
  try {
    const conflicted = readFileSync(path.join(repo.work, "app.txt"), "utf8");
    assert.match(conflicted, /^<<<<<<< /m, "the fixture leaves conflict markers");

    // The agent's normal outcome: resolve the file contents, leave staging to
    // the platform (or stage it itself — both paths are covered below).
    writeFileSync(path.join(repo.work, "app.txt"), "resolved from both sides\n");

    const events: Array<{ type: string; payload: Record<string, any> }> = [];
    await finalizeRun(context(repo.work, (type, payload) => events.push({ type, payload })), {
      lastText: "Resolved app.txt",
      toolCalls: 3,
      fallbackSummary: "done",
    });

    const commit = events.find((event) => event.type === "git.commit");
    assert.ok(commit, "the platform reported the commit");
    const parents = commit.payload.parents as string[];
    assert.equal(parents.length, 2, "a merge commit has exactly two parents");
    assert.deepEqual([...parents].sort(), [repo.featureHead, repo.baseHead].sort());

    assert.equal(git(repo.work, ["show", "HEAD:app.txt"]).trim(), "resolved from both sides");
    assert.equal(git(repo.work, ["show", "HEAD:keep.txt"]).trim(), "untouched");
    assert.throws(() => git(repo.work, ["rev-parse", "-q", "--verify", "MERGE_HEAD"]));

    // Exit 0 from merge-tree is the same check the platform uses before a push:
    // the branch no longer conflicts with the latest base.
    const tree = git(repo.work, ["merge-tree", "--write-tree", "HEAD", "origin/main"]).trim();
    assert.match(tree, /^[0-9a-f]{40,64}$/, "merge-tree produced a mergeable tree");
  } finally {
    rmSync(repo.root, { recursive: true, force: true });
  }
});

test("an unresolved conflict stops loudly, aborts the merge and leaves the branch unchanged", async () => {
  const repo = conflictedRepo();
  try {
    const events: Array<{ type: string; payload: Record<string, any> }> = [];
    await assert.rejects(
      finalizeRun(context(repo.work, (type, payload) => events.push({ type, payload })), {
        lastText: "",
        toolCalls: 0,
        fallbackSummary: "done",
      }),
      (err: Error) => {
        assert.match(err.message, /app\.txt/, "the error names the conflicting path");
        assert.match(err.message, /ours: [0-9a-f]{7,}/i, "the error names our side");
        assert.match(err.message, /theirs: [0-9a-f]{7,}/i, "the error names the other side");
        assert.match(err.message, /merge was aborted/i);
        return true;
      },
    );

    assert.equal(events.some((event) => event.type === "git.commit"), false);
    assert.equal(git(repo.work, ["status", "--porcelain"]).trim(), "", "the aborted merge leaves a clean tree");
    assert.equal(git(repo.work, ["rev-parse", "HEAD"]).trim(), repo.featureHead, "HEAD did not move");
    assert.throws(() => git(repo.work, ["rev-parse", "-q", "--verify", "MERGE_HEAD"]));
  } finally {
    rmSync(repo.root, { recursive: true, force: true });
  }
});

test("the writable git roots are this worktree's admin dir and shared stores, not the common root", async () => {
  const root = mkdtempSync(path.join(tmpdir(), "autopilot-git-roots-"));
  try {
    const main = path.join(root, "main");
    git(root, ["init", "-q", "-b", "main", main]);
    writeFileSync(path.join(main, "README.md"), "# base\n");
    git(main, ["add", "-A"]);
    git(main, ["commit", "-qm", "base"]);

    const linked = path.join(root, "linked");
    git(main, ["worktree", "add", "-q", "-b", "feature", linked]);

    const dirs = await writableGitDirs(linked);
    const admin = git(linked, ["rev-parse", "--absolute-git-dir"]).trim();
    const common = git(linked, ["rev-parse", "--git-common-dir"]).trim();
    assert.deepEqual(
      [...dirs].sort(),
      [admin, path.join(common, "objects"), path.join(common, "refs"), path.join(common, "logs")].sort(),
    );
    assert.ok(dirs.includes(admin), "the per-worktree admin dir is writable");
    assert.ok(dirs.includes(path.join(common, "objects")), "the object store is writable");
    assert.ok(dirs.includes(path.join(common, "refs")), "the ref store is writable");
    assert.ok(dirs.includes(path.join(common, "logs")), "reflogs are writable");
    assert.equal(dirs.includes(common), false, "the common root (hooks/config/other worktrees) is not writable");
    assert.equal(dirs.includes(linked), false, "the grant is metadata, not a second writable checkout");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a resolved file that keeps a lone ======= line and a failing pre-commit hook still commit", async () => {
  const repo = conflictedRepo();
  try {
    writeFileSync(path.join(repo.work, "app.txt"), "Title\n=======\nresolved\n");
    const hook = path.join(git(repo.work, ["rev-parse", "--git-path", "hooks"]).trim(), "pre-commit");
    const hookPath = path.isAbsolute(hook) ? hook : path.join(repo.work, hook);
    mkdirSync(path.dirname(hookPath), { recursive: true });
    writeFileSync(hookPath, "#!/bin/sh\nexit 1\n", { mode: 0o755 });

    const events: Array<{ type: string; payload: Record<string, any> }> = [];
    await finalizeRun(context(repo.work, (type, payload) => events.push({ type, payload })), {
      lastText: "Resolved",
      toolCalls: 1,
      fallbackSummary: "done",
    });
    const commit = events.find((event) => event.type === "git.commit");
    assert.equal((commit?.payload.parents as string[]).length, 2);
  } finally {
    rmSync(repo.root, { recursive: true, force: true });
  }
});
