import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_PROJECT_WORKFLOW,
  PROJECT_WORKFLOW_KEY,
  ProjectWorkflowSchema,
  UNSET_PROJECT_WORKFLOW,
  keepProjectWorkflow,
  projectWorkflow,
} from "./project-workflow";

function node(id: string, order: number, lead: boolean) {
  return { id, title: id, plugin: `autopilot.${id}`, view: `autopilot.${id}/view`, order, lead };
}

function workflow(nodes: ReturnType<typeof node>[]) {
  return { version: 1, name: "Mine", nodes };
}

test("the preset is Planning leading Engineering, Design and Canvas, in that order", () => {
  const ordered = [...DEFAULT_PROJECT_WORKFLOW.nodes].sort((a, b) => a.order - b.order);
  assert.deepEqual(
    ordered.map((n) => [n.view, n.lead]),
    [
      ["autopilot.planning/view", true],
      ["autopilot.engineering/view", false],
      ["autopilot.design/view", false],
      ["autopilot.canvas/view", false],
    ],
  );
});

test("a workflow may list any nodes, and at most one Project Lead", () => {
  const none = ProjectWorkflowSchema.safeParse(workflow([node("planning", 0, false)]));
  assert.equal(none.success, true, "a lead is opt-in");
  assert.equal(ProjectWorkflowSchema.safeParse(workflow([])).success, true, "a project can save no nodes");
  const two = ProjectWorkflowSchema.safeParse(workflow([node("planning", 0, true), node("design", 1, true)]));
  assert.equal(two.success, false);
  assert.equal(
    two.error?.issues[0]?.message,
    "A workflow can mark at most one Project Lead; 2 nodes are marked as the lead (planning, design).",
  );
  assert.equal(ProjectWorkflowSchema.safeParse(workflow([node("planning", 0, true), node("design", 1, false)])).success, true);
  const dangling = ProjectWorkflowSchema.safeParse({
    ...workflow([node("planning", 0, true)]),
    entry: "missing",
    links: [{ from: "planning", to: "gone", trigger: "design.requested" }],
  });
  assert.equal(dangling.success, false);
  assert.deepEqual(
    dangling.error?.issues.map((issue) => issue.message),
    [
      'The entry point "missing" is not one of this workflow\'s nodes.',
      'The link from "planning" to "gone" names a node this workflow does not have.',
    ],
  );
});

test("a saved workflow is read; none, or one this build cannot read, is empty", () => {
  const saved = workflow([node("planning", 0, true), node("engineering", 1, false)]);
  const view = projectWorkflow({ [PROJECT_WORKFLOW_KEY]: saved, planning: {} });
  assert.equal(view.source, "saved");
  assert.equal(view.workflow.nodes.length, 2);
  assert.equal(projectWorkflow(JSON.stringify({ workflow: saved })).source, "saved");
  for (const configuration of [{}, null, { workflow: { version: 2 } }, "not json"]) {
    assert.deepEqual(projectWorkflow(configuration), { workflow: UNSET_PROJECT_WORKFLOW, source: "unset" });
  }
  assert.equal(UNSET_PROJECT_WORKFLOW.nodes.length, 0);
  assert.notEqual(DEFAULT_PROJECT_WORKFLOW, UNSET_PROJECT_WORKFLOW);
});

test("unknown fields are kept for a later editor", () => {
  const input = { ...workflow([{ ...node("planning", 0, true), position: { x: 1, y: 2 } } as never]), origin: "community" };
  const parsed = ProjectWorkflowSchema.parse(input) as Record<string, unknown> & { nodes: Array<Record<string, unknown>> };
  assert.equal(parsed.origin, "community");
  assert.deepEqual(parsed.nodes[0]?.position, { x: 1, y: 2 });
});

test("saving a whole configuration keeps the stored workflow and cannot set one", () => {
  const stored = workflow([node("planning", 0, true)]);
  assert.deepEqual(keepProjectWorkflow({ workflow: stored, a: 1 }, { b: 2 }), { b: 2, workflow: stored });
  assert.deepEqual(keepProjectWorkflow({ workflow: stored }, { workflow: workflow([]) }), { workflow: stored });
  assert.deepEqual(keepProjectWorkflow({}, { workflow: workflow([]), b: 2 }), { b: 2 });
  assert.deepEqual(keepProjectWorkflow(JSON.stringify({ workflow: stored }), { b: 2 }), { b: 2, workflow: stored });
});
