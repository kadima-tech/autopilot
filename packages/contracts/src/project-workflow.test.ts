import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_PROJECT_WORKFLOW,
  PROJECT_WORKFLOW_KEY,
  ProjectWorkflowSchema,
  keepProjectWorkflow,
  projectWorkflow,
} from "./project-workflow";
import { workflowEntry } from "./workflow-events";

function node(id: string, order: number, lead: boolean) {
  return { id, title: id, plugin: `autopilot.${id}`, view: `autopilot.${id}/view`, order, lead };
}

function workflow(nodes: ReturnType<typeof node>[]) {
  return { version: 1, name: "Mine", nodes };
}

test("a node with no view is a step without a screen", () => {
  const parsed = ProjectWorkflowSchema.parse({
    version: 1,
    name: "Mine",
    nodes: [
      { id: "planning", title: "Planning", plugin: "autopilot.planning", view: "autopilot.planning/view", agent: "autopilot.planning/pm", order: 0, lead: true },
      { id: "review", title: "Review", plugin: "autopilot.review", agent: "autopilot.review/agent", order: 4, lead: false },
    ],
  });
  assert.equal(parsed.nodes[1]?.view, undefined);
  assert.equal(parsed.nodes[1]?.agent, "autopilot.review/agent");
});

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

test("the entry point and the Project Lead are one node", () => {
  const none = ProjectWorkflowSchema.safeParse(workflow([node("planning", 0, false)]));
  assert.equal(none.success, false);
  assert.equal(none.error?.issues[0]?.message, "A workflow with nodes needs an entry point, the Project Lead.");
  assert.equal(ProjectWorkflowSchema.safeParse(workflow([])).success, true, "a project can save no nodes");
  const byLead = ProjectWorkflowSchema.parse(workflow([node("planning", 0, true)]));
  assert.equal(workflowEntry(byLead)?.id, "planning", "a lead flag is the entry");
  const byEntry = ProjectWorkflowSchema.parse({ ...workflow([node("design", 0, false)]), entry: "design" });
  assert.equal(workflowEntry(byEntry)?.id, "design");
  const split = ProjectWorkflowSchema.safeParse({ ...workflow([node("planning", 0, true)]), entry: "planning" });
  assert.equal(split.success, true);
  const disagree = ProjectWorkflowSchema.safeParse({
    ...workflow([node("planning", 0, true), node("design", 1, false)]),
    entry: "design",
  });
  assert.equal(disagree.success, false);
  assert.equal(
    disagree.error?.issues[0]?.message,
    'The entry point and the Project Lead must be the same node ("design" is the entry and "planning" is marked as the lead).',
  );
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
