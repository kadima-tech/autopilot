import assert from "node:assert/strict";
import test from "node:test";
import { AUTOPILOT_RULES, CONFLICT_FIX_RULES, buildPrompt, buildSystemPrompt, buildTaskPrompt } from "./prompt";

const task = { title: "Add retries", objective: "Retry transient failures.", risk: "low" };

test("the rules lead the combined prompt", () => {
  const prompt = buildPrompt({ task });
  assert.equal(prompt.startsWith(AUTOPILOT_RULES), true);
  assert.equal(prompt.endsWith(buildTaskPrompt({ task })), true);
});

test("the system prompt is the rules alone", () => {
  assert.equal(buildSystemPrompt(), AUTOPILOT_RULES);
});

test("an empty objective still produces a complete task", () => {
  assert.match(buildTaskPrompt({ task: { ...task, objective: "" } }), /Complete the task described above\./);
});

test("an engineering kick-off points at the authoritative pinned design and how to read it", () => {
  const design = {
    reviewId: "dreview_1",
    versionId: "dver_spec",
    version: 2,
    title: "Checkout review spec",
    mode: "annotated-spec" as const,
    format: "markdown" as const,
    path: "/tmp/worktree/.autopilot/design/dreview_1/dver_spec-v2.md",
  };
  const prompt = buildTaskPrompt({ task: { ...task, design } });

  assert.match(prompt, /## Pinned design \(authoritative\)/);
  assert.match(prompt, /Design review: `dreview_1`/);
  assert.match(prompt, /Pinned version: \*\*2\*\* \(`dver_spec`\) — authoritative/);
  assert.match(prompt, /Location: `\/tmp\/worktree\/\.autopilot\/design\/dreview_1\/dver_spec-v2\.md`/);
  assert.match(prompt, /design review record is the source of truth/);
  assert.match(prompt, /materialised read-only for this worktree/);
  assert.doesNotMatch(buildTaskPrompt({ task }), /## Pinned design \(authoritative\)/);
});

test("the rules cover the platform contract", () => {
  for (const phrase of ["platform handles git", "unattended", "pull/merge request", "subagent"]) {
    assert.match(AUTOPILOT_RULES, new RegExp(phrase, "i"));
  }
});

test("the merge-conflict exception is scoped to conflict-fix runs", () => {
  const normal = buildPrompt({ task });
  assert.equal(normal.includes(CONFLICT_FIX_RULES), false);
  assert.equal(normal.includes("merge --no-ff --no-commit"), false);

  const conflict = buildPrompt({ task, conflictFix: true });
  assert.equal(conflict.startsWith(AUTOPILOT_RULES), true);
  assert.equal(conflict.includes(CONFLICT_FIX_RULES), true);
  assert.match(conflict, /git merge --no-ff --no-commit/);
  assert.match(conflict, /Do not commit, push, rebase/);
  assert.match(buildSystemPrompt({ conflictFix: true }), /Merge-conflict exception/);
});

const tools = {
  openChangeUrl: "http://127.0.0.1:3001/api/agent/tools/open-change",
  imageUrl: "http://127.0.0.1:3001/api/agent/tools/attach-image",
  token: "run-token",
};

test("the screenshot tool is advertised even without a review remote", () => {
  const prompt = buildTaskPrompt({ task, tools: { ...tools, openChangeUrl: null } });

  assert.match(prompt, /autopilot image add/);
  assert.equal(prompt.includes("autopilot pr open"), false);
});

test("the pull request and screenshot tools are advertised when both are usable", () => {
  const prompt = buildTaskPrompt({ task, tools });

  assert.match(prompt, /autopilot pr open/);
  assert.match(prompt, /autopilot image add/);
});

test("no run tools means neither hand-off is advertised", () => {
  const prompt = buildTaskPrompt({ task, tools: null });

  assert.equal(prompt.includes("autopilot image add"), false);
  assert.equal(prompt.includes("autopilot pr open"), false);
});


test("design prompts describe artifact work without the engineering PR lifecycle", () => {
  const ctx = { purpose: "design" as const, task: { title: "Design checkout", objective: "Explore three directions", risk: "low" } };
  assert.match(buildSystemPrompt(ctx), /design agent in Autopilot Design/);
  const prompt = buildPrompt(ctx);
  assert.match(prompt, /design-artifact.json/);
  assert.match(prompt, /Explore three directions/);
  assert.doesNotMatch(prompt, /autopilot pr open|git commit/);
});

test("breakout prompts carry the one problem and only the scoped tools", () => {
  const ctx = {
    purpose: "breakout" as const,
    task: { title: "Breakout: compare imports", objective: "Focused breakout problem: compare the two import paths.", risk: "low" },
  };
  assert.match(buildSystemPrompt(ctx), /breakout agent inside Autopilot Planning/);
  const prompt = buildPrompt(ctx);
  assert.match(prompt, /Focused breakout problem: compare the two import paths/);
  // The scoped tool list is exactly context, note and create_task proposals.
  assert.match(prompt, /autopilot planning context/);
  assert.match(prompt, /autopilot planning note/);
  assert.match(prompt, /"kind":"create_task"/);
  assert.doesNotMatch(prompt, /autopilot planning plan\b|autopilot planning refine|autopilot planning focus|"kind":"delegate"|"kind":"update_task"/);
  assert.match(prompt, /nothing is created and no worker starts until the user explicitly approves/i);
  assert.match(prompt, /capture is not refinement/i);
  assert.match(prompt, /Do not claim the findings were returned/);
});
