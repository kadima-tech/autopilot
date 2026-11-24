import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_PROJECT_WORKFLOW,
  PROJECT_WORKFLOW_KEY,
  ProjectWorkflowSchema,
  keepProjectWorkflow,
  projectWorkflow,
} from "./project-workflow";

function node(id: string, order: number, lead: boolean) {
  return { id, title: id, plugin: `autopilot.${id}`, view: `autopilot.${id}/view`, order, lead };
}

function workflow(nodes: ReturnType<typeof node>[]) {
  return { version: 1, name: "Mine", nodes };
}

test("the default is Planning leading Engineering, Design and Canvas, in that order", () => {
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

test("a workflow with no Project Lead or two is refused with a clear error", () => {
  const none = ProjectWorkflowSchema.safeParse(workflow([node("planning", 0, false)]));
  assert.equal(none.success, false);
  assert.deepEqual(none.error?.issues.map((issue) => [issue.path, issue.message]), [
    [["nodes"], "A workflow needs exactly one Project Lead; no node is marked as the lead."],
  ]);
  const two = ProjectWorkflowSchema.safeParse(workflow([node("planning", 0, true), node("design", 1, true)]));
  assert.equal(two.success, false);
  assert.equal(
    two.error?.issues[0]?.message,
    "A workflow needs exactly one Project Lead; 2 nodes are marked as the lead (planning, design).",
  );
  assert.equal(ProjectWorkflowSchema.safeParse(workflow([])).success, false);
  assert.equal(ProjectWorkflowSchema.safeParse(workflow([node("planning", 0, true), node("design", 1, false)])).success, true);
});

test("a saved workflow is read; none, or one this build cannot read, is the default", () => {
  const saved = workflow([node("planning", 0, true), node("engineering", 1, false)]);
  const view = projectWorkflow({ [PROJECT_WORKFLOW_KEY]: saved, planning: {} });
  assert.equal(view.source, "saved");
  assert.equal(view.workflow.nodes.length, 2);
  assert.equal(projectWorkflow(JSON.stringify({ workflow: saved })).source, "saved");
  for (const configuration of [{}, null, { workflow: { version: 2 } }, "not json"]) {
    assert.deepEqual(projectWorkflow(configuration), { workflow: DEFAULT_PROJECT_WORKFLOW, source: "default" });
  }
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
