import assert from "node:assert/strict";
import test from "node:test";
import { AUTOPILOT_RULES, buildPrompt, buildSystemPrompt, buildTaskPrompt } from "./prompt";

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

test("the rules cover the platform contract", () => {
  for (const phrase of ["platform handles git", "unattended", "pull/merge request", "subagent"]) {
    assert.match(AUTOPILOT_RULES, new RegExp(phrase, "i"));
  }
});
