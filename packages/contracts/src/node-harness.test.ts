import assert from "node:assert/strict";
import test from "node:test";
import { ProjectWorkflowNodeSchema, nodeHarnessChoice, nodeHarnessDefault, nodeHarnessMissing } from "./index";

const node = { id: "review", title: "Review", plugin: "autopilot.review", agent: "autopilot.review/agent", order: 1 };

test("a step's own choice wins over every project default", () => {
  const configuration = { defaultHarness: "codex", planning: { workerAdapter: "claude", workerModel: "sonnet" } };
  assert.deepEqual(nodeHarnessChoice({ harness: { adapter: "dsh", model: "deepseek-flash", profileId: "work" } }, configuration), {
    adapter: "dsh",
    model: "deepseek-flash",
    profileId: "work",
    source: "node",
  });
});

test("without a choice the step uses the project worker default, then the project's default harness", () => {
  assert.deepEqual(nodeHarnessChoice({}, { defaultHarness: "codex", planning: { workerAdapter: "claude", workerModel: "sonnet" } }), {
    adapter: "claude",
    model: "sonnet",
    profileId: null,
    source: "worker",
  });
  assert.deepEqual(nodeHarnessChoice(undefined, { defaultHarness: "codex", planning: {} }), {
    adapter: "codex",
    model: null,
    profileId: null,
    source: "project",
  });
  assert.deepEqual(nodeHarnessDefault(JSON.stringify({ planning: { workerAdapter: " claude " } })), {
    adapter: "claude",
    model: null,
    profileId: null,
    source: "worker",
  });
});

test("with nothing set there is no harness, and the step says what to set", () => {
  assert.equal(nodeHarnessChoice({}, {}), null);
  assert.equal(nodeHarnessChoice({ harness: { adapter: "  " } }, {}), null);
  assert.match(nodeHarnessMissing("Review"), /^Review has no harness: choose one for this step on the workflow screen/);
});

test("a node saves its harness choice, trimmed, and refuses an empty harness", () => {
  const parsed = ProjectWorkflowNodeSchema.parse({ ...node, harness: { adapter: " claude ", model: "opus" } });
  assert.deepEqual(parsed.harness, { adapter: "claude", model: "opus" });
  assert.equal(ProjectWorkflowNodeSchema.parse(node).harness, undefined);
  assert.equal(ProjectWorkflowNodeSchema.safeParse({ ...node, harness: { adapter: "" } }).success, false);
});
