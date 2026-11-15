import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { leaseChat } from "@autopilot/contracts/worker-protocol";
import { composeRunPrompt } from "./prompt";
import { commitWorktreeChanges, harnessModel, maxCommitFiles, stageWorktree } from "./shared";
import type { AdapterContext } from "./types";

/**
 * Regression: an exclude pathspec that names an ignored path makes `git add`
 * fail outright.
 *
 * Attachments put `.autopilot/` in `.git/info/exclude`, so the old
 * `git add -A -- . :(exclude).autopilot` failed with "The following paths are
 * ignored by one of your .gitignore files" — and every run with an attachment
 * died at commit time.
 */
function repo(): string {
  const dir = mkdtempSync(path.join(tmpdir(), "autopilot-stage-"));
  const git = (...args: string[]) =>
    execFileSync("git", args, {
      cwd: dir,
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: "test",
        GIT_AUTHOR_EMAIL: "test@localhost",
        GIT_COMMITTER_NAME: "test",
        GIT_COMMITTER_EMAIL: "test@localhost",
      },
      stdio: "pipe",
    });
  git("init", "-q", "-b", "main", ".");
  writeFileSync(path.join(dir, "README.md"), "# base\n");
  git("add", "-A");
  git("commit", "-qm", "init");
  // What the attachment pipeline does: the scratch dir is ignored, not tracked.
  writeFileSync(path.join(dir, ".git", "info", "exclude"), ".autopilot\n");
  mkdirSync(path.join(dir, ".autopilot", "attachments"), { recursive: true });
  writeFileSync(path.join(dir, ".autopilot", "attachments", "screenshot.txt"), "binary-ish\n");
  return dir;
}

test("stages work even though .autopilot is ignored", async () => {
  const dir = repo();
  writeFileSync(path.join(dir, "feature.txt"), "real change\n");

  await stageWorktree(dir);

  const staged = execFileSync("git", ["diff", "--cached", "--name-only"], { cwd: dir, encoding: "utf8" });
  assert.match(staged, /feature\.txt/, "the agent's change is staged");
  assert.doesNotMatch(staged, /\.autopilot/, "scratch stays out of the commit");
});

test("works when .autopilot is not ignored at all", async () => {
  const dir = mkdtempSync(path.join(tmpdir(), "autopilot-stage-"));
  const git = (...args: string[]) =>
    execFileSync("git", args, {
      cwd: dir,
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: "test",
        GIT_AUTHOR_EMAIL: "test@localhost",
        GIT_COMMITTER_NAME: "test",
        GIT_COMMITTER_EMAIL: "test@localhost",
      },
      stdio: "pipe",
    });
  git("init", "-q", "-b", "main", ".");
  writeFileSync(path.join(dir, "README.md"), "# base\n");
  git("add", "-A");
  git("commit", "-qm", "init");

  mkdirSync(path.join(dir, ".autopilot"), { recursive: true });
  writeFileSync(path.join(dir, ".autopilot", "scratch.txt"), "scratch\n");
  writeFileSync(path.join(dir, "feature.txt"), "real change\n");

  await stageWorktree(dir);

  const staged = execFileSync("git", ["diff", "--cached", "--name-only"], { cwd: dir, encoding: "utf8" });
  assert.match(staged, /feature\.txt/);
  assert.doesNotMatch(staged, /\.autopilot/, "scratch is unstaged, not committed");
});


test("dependency caches inside the worktree stay out of the commit, at any depth", async () => {
  const dir = repo();
  for (const cache of [".cargo/registry/src/x", "apps/.cargo/registry/cache/y", "web/node_modules/left-pad"]) {
    mkdirSync(path.join(dir, cache), { recursive: true });
    writeFileSync(path.join(dir, cache, "file.rs"), "cached\n");
  }
  writeFileSync(path.join(dir, "feature.txt"), "real change\n");

  const committed = await commitWorktreeChanges(dir, "feature");
  assert.deepEqual(committed?.files, ["feature.txt"]);
});

test("a run that only touched caches commits nothing instead of failing", async () => {
  const dir = repo();
  mkdirSync(path.join(dir, ".cargo", "registry"), { recursive: true });
  writeFileSync(path.join(dir, ".cargo", "registry", "index"), "cached\n");
  assert.equal(await commitWorktreeChanges(dir, "nothing"), null);
});

test("an oversized change is refused, names its largest directories and leaves the index clean", async () => {
  const dir = repo();
  const previous = process.env.AUTOPILOT_MAX_COMMIT_FILES;
  process.env.AUTOPILOT_MAX_COMMIT_FILES = "5";
  try {
    mkdirSync(path.join(dir, ".data-screens", "pgdata"), { recursive: true });
    for (let i = 0; i < 8; i++) writeFileSync(path.join(dir, ".data-screens", "pgdata", `f${i}`), `${i}\n`);
    writeFileSync(path.join(dir, "feature.txt"), "real change\n");
    await assert.rejects(commitWorktreeChanges(dir, "too big"), /changed 9 files, more than the 5[\s\S]*\.data-screens\/pgdata\/ \(8\)/);
    const staged = execFileSync("git", ["diff", "--cached", "--name-only"], { cwd: dir, encoding: "utf8" });
    assert.equal(staged, "");
    const head = execFileSync("git", ["log", "--format=%s"], { cwd: dir, encoding: "utf8" });
    assert.equal(head.trim(), "init");
  } finally {
    if (previous === undefined) delete process.env.AUTOPILOT_MAX_COMMIT_FILES;
    else process.env.AUTOPILOT_MAX_COMMIT_FILES = previous;
  }
});

test("the commit size limit defaults to 1000 and ignores nonsense overrides", () => {
  assert.equal(maxCommitFiles({}), 1000);
  assert.equal(maxCommitFiles({ AUTOPILOT_MAX_COMMIT_FILES: "50000" }), 50000);
  assert.equal(maxCommitFiles({ AUTOPILOT_MAX_COMMIT_FILES: "lots" }), 1000);
  assert.equal(maxCommitFiles({ AUTOPILOT_MAX_COMMIT_FILES: "-3" }), 1000);
});

test("an imported run model reaches the harness, while bare adapter defaults do not", () => {
  const ctx = (model: string, settings: Record<string, unknown> = {}) =>
    ({ model, profile: { settings } }) as never;

  assert.equal(harnessModel(ctx("sonnet"), "claude"), "sonnet");
  assert.equal(harnessModel(ctx("codex/gpt-5.4"), "codex"), "gpt-5.4");
  assert.equal(harnessModel(ctx("claude/default"), "claude"), undefined);
  assert.equal(harnessModel(ctx("claude/opus", { model: "haiku" }), "claude"), "haiku");
  assert.equal(harnessModel(ctx("claude/opus", { model: "default" }), "claude"), undefined);
  assert.equal(harnessModel(ctx("claude/opus", { model: "claude/default" }), "claude"), undefined);
  assert.equal(harnessModel(ctx("default"), "claude"), undefined);
  assert.equal(harnessModel(ctx(""), "claude"), undefined);
});

test("the combined adapter prompt carries the pinned design reference", () => {
  const ctx = {
    runId: "run_test",
    worktree: "/tmp/worktree",
    branch: "feature",
    baseBranch: "main",
    model: "test/model",
    profile: null,
    task: {
      title: "Implement checkout",
      objective: "Build the approved design.",
      risk: "low",
      design: {
        reviewId: "dreview_1",
        versionId: "dver_spec",
        version: 2,
        title: "Checkout review spec",
        mode: "annotated-spec" as const,
        format: "markdown" as const,
        path: "/tmp/worktree/.autopilot/design/dreview_1/dver_spec-v2.md",
      },
    },
    emit: () => {},
    signal: new AbortController().signal,
    log: () => {},
  };

  const prompt = composeRunPrompt(leaseChat("workstream"), ctx).combined;
  assert.match(prompt, /## Pinned design \(authoritative\)/);
  assert.match(prompt, /dreview_1/);
  assert.match(prompt, /dver_spec-v2\.md/);
});

test("the conflict-fix git exception reaches the combined adapter prompt last", () => {
  const ctx = {
    runId: "run_test",
    worktree: "/tmp/worktree",
    branch: "feature",
    baseBranch: "main",
    model: "test/model",
    profile: null,
    task: { title: "Resolve conflict", objective: "Merge main.", risk: "low" },
    emit: () => {},
    signal: new AbortController().signal,
    log: () => {},
  };

  const normal = composeRunPrompt(leaseChat("workstream"), ctx).combined;
  assert.equal(normal.includes("Merge-conflict exception"), false);

  const conflict = composeRunPrompt(leaseChat("workstream", { conflictFix: true }), ctx).combined;
  assert.equal(conflict.includes("Merge-conflict exception"), true);
  assert.ok(
    conflict.indexOf("Merge-conflict exception") > conflict.indexOf("# Pull request skill"),
    "the narrow exception comes after the portable contract",
  );
});
