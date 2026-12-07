import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { PULL_REQUEST_SKILL, composeAgentPrompt } from "@autopilot/contracts";

// apps/plugin-host/src/domain -> repository root
const skillPath = fileURLToPath(new URL("../../../../skills/pull-request/SKILL.md", import.meta.url));

test("the checked-in skill mirrors the prompt contract", () => {
  const file = readFileSync(skillPath, "utf8");

  assert.match(file, /^---\nname: pull-request\n/, "the skill needs discoverable frontmatter");
  assert.ok(
    file.trimEnd().endsWith(PULL_REQUEST_SKILL.trimEnd()),
    "skills/pull-request/SKILL.md has drifted from PULL_REQUEST_SKILL",
  );
});

test("the prompt pins the run to its own worktree and the latest base", () => {
  const prompt = composeAgentPrompt({
    title: "Add pagination to the events feed",
    objective: "Page the feed without losing tied timestamps.",
    worktree: "/tmp/autopilot/runs/run_123",
    branch: "run/abc12345",
    baseBranch: "main",
    workstreamBranch: "agent/events-feed-12345",
  });

  assert.match(prompt, /^# Task\n\nAdd pagination to the events feed/m);
  assert.match(prompt, /Worktree: `\/tmp\/autopilot\/runs\/run_123`/);
  assert.match(prompt, /Run branch: `run\/abc12345`/);
  assert.match(prompt, /Workstream branch: `agent\/events-feed-12345`/);
  assert.match(prompt, /Target base: `main`/);
  assert.match(prompt, /latest `origin\/main`/);
  assert.ok(prompt.includes(PULL_REQUEST_SKILL), "the full contract must be in the prompt");
});

test("the contract names the non-negotiables", () => {
  for (const phrase of [
    "Your branch is yours",
    "Do not git push",
    "every change to main",
    "git merge-tree",
    "merge conflicts",
    "autopilot pr open",
    "Definition of done",
  ]) {
    assert.ok(PULL_REQUEST_SKILL.includes(phrase), `the contract is missing: ${phrase}`);
  }
});

test("the prompt falls back to main and the run branch when metadata is absent", () => {
  const prompt = composeAgentPrompt({
    title: "Fix the parser",
    objective: "",
    worktree: "/tmp/run",
    branch: "run/feed",
  });

  assert.match(prompt, /Target base: `main`/);
  assert.match(prompt, /Workstream branch: `run\/feed`/);
  assert.match(prompt, /Complete the task described above\./);
});
