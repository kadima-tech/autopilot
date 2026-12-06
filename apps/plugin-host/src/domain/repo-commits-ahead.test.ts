import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { RepoManager } from "./repo-manager";

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", ["-C", cwd, ...args], {
    encoding: "utf8",
    env: { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" },
  }).trim();
}

test("commitsAhead counts a branch's own commits and reports an empty branch as 0", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "autopilot-ahead-"));
  try {
    git(root, "init", "-q", "-b", "main");
    await writeFile(path.join(root, "a.txt"), "a\n");
    git(root, "add", "a.txt");
    git(root, "commit", "-q", "-m", "base");
    git(root, "branch", "agent/empty");
    git(root, "checkout", "-q", "-b", "agent/work");
    await writeFile(path.join(root, "b.txt"), "b\n");
    git(root, "add", "b.txt");
    git(root, "commit", "-q", "-m", "work");

    const repos = new RepoManager(root);
    assert.equal(await repos.commitsAhead(root, "main", "agent/empty"), 0);
    assert.equal(await repos.commitsAhead(root, "main", "agent/work"), 1);
    assert.equal(await repos.commitsAhead(root, "main", "agent/missing"), null);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
