import assert from "node:assert/strict";
import test from "node:test";
import { DEFAULT_PROJECT_WORKFLOW, ProjectWorkflowSchema } from "./project-workflow";
import { composePrompt, REVIEW_RULES } from "./prompt-parts";
import { leaseChat } from "./worker-protocol";
import {
  builtinNodeContainers,
  chatSpecFromContainer,
  containerFromContribution,
  containersInEffect,
  leaseTemplate,
  linkTrigger,
  nodeConfig,
  nodeOptions,
  routeWorkflowEvent,
  setNodeContainers,
  workflowEntry,
  WORKFLOW_EVENT_TYPES,
} from "./workflow-events";

const containers = builtinNodeContainers();

test("every built-in chat surface is one container, and its chat tools are its lease tools", () => {
  const surfaces = ["workstream", "planning", "breakout", "design", "supervisor", "canvas"];
  for (const surface of surfaces) {
    const container = containers.find((entry) => entry.surface === surface);
    assert.ok(container, surface);
    const spec = chatSpecFromContainer(container);
    const lease = leaseTemplate(container);
    assert.deepEqual(spec.tools, container.tools);
    assert.deepEqual(lease.tools, container.tools);
    assert.deepEqual(spec.prompt, lease.prompt);
    assert.equal(spec.surface, surface);
    assert.equal(lease.surface, surface);
  }
  const workstream = containers.find((entry) => entry.surface === "workstream");
  assert.ok(workstream?.tools.includes("memory.propose"), "the lease grant is the chat spec's tool list");
  assert.equal(leaseTemplate(containers.find((entry) => entry.surface === "canvas")!).session, "harness-resume");
  assert.equal(leaseTemplate(workstream!).session, "harness-resume");
  assert.equal(chatSpecFromContainer(workstream!).session, "harness-resume");
});

test("the preset routes today's flows, and only along its links", () => {
  assert.equal(workflowEntry(DEFAULT_PROJECT_WORKFLOW)?.id, "planning");
  const to = (type: string, source?: string) =>
    routeWorkflowEvent(DEFAULT_PROJECT_WORKFLOW, { type, sourceNodeId: source }).map((delivery) => delivery.to.id);
  assert.deepEqual(to("ticket.ready", "planning"), ["engineering"]);
  assert.deepEqual(to("design.requested", "planning"), ["design"]);
  assert.deepEqual(to("direction.proposed", "planning"), ["canvas"]);
  assert.deepEqual(to("design.approved", "design"), ["engineering"]);
  assert.deepEqual(to("work.reported", "engineering"), ["planning"]);
  assert.deepEqual(to("design.requested", "engineering"), ["planning"], "no link from that node, so the entry receives it");
  assert.deepEqual(to("ci.status_changed"), ["planning"], "an event with no link goes to the entry");
  for (const type of WORKFLOW_EVENT_TYPES) {
    assert.equal(typeof type, "string");
  }
});

test("an event with no link is delivered to the entry, and a saved workflow is not given extra nodes", () => {
  const saved = ProjectWorkflowSchema.parse({
    version: 1,
    name: "Lean",
    nodes: [{ id: "engineering", title: "Engineering", plugin: "autopilot.engineering", view: "autopilot.engineering/view", order: 0, lead: true }],
    links: [],
  });
  assert.equal(workflowEntry(saved)?.id, "engineering");
  assert.deepEqual(
    routeWorkflowEvent(saved, { type: "work.reported" }).map((delivery) => delivery.to.id),
    ["engineering"],
  );
  assert.equal(saved.nodes.length, 1);
});

test("a changed link moves the event, and two plugins can offer one capability", () => {
  const reviewA = containerFromContribution("acme.review", {
    id: "agent",
    kind: "node",
    title: "Review",
    capability: "review",
    subscribes: ["design.approved"],
    emits: ["work.state_changed"],
  });
  const reviewB = containerFromContribution("other.review", {
    id: "agent",
    kind: "node",
    title: "Other review",
    capability: "review",
    subscribes: ["design.approved"],
    emits: [],
  });
  assert.equal(reviewA?.capability, "review");
  assert.equal(reviewB?.capability, "review");
  assert.notEqual(reviewA?.id, reviewB?.id);
  const known = containersInEffect([
    { id: "acme.review", contributes: [{ id: "agent", kind: "node", title: "Review", capability: "review", subscribes: ["design.approved"] }] },
    { id: "other.review", contributes: [{ id: "agent", kind: "node", title: "Other review", capability: "review", subscribes: ["design.approved"] }] },
  ]);
  const workflow = {
    ...DEFAULT_PROJECT_WORKFLOW,
    nodes: [
      ...DEFAULT_PROJECT_WORKFLOW.nodes,
      { id: "review", title: "Review", plugin: "acme.review", view: "acme.review/view", agent: "acme.review/agent", order: 4, lead: false },
    ],
    links: [
      { from: "design", to: "review", trigger: "design.approved" },
    ],
  };
  const deliveries = routeWorkflowEvent(workflow, { type: "design.approved", sourceNodeId: "design" }, known);
  assert.deepEqual(deliveries.map((delivery) => delivery.agent), ["acme.review/agent"]);
  assert.equal(deliveries[0]?.capability, "review");
  assert.equal(deliveries.some((delivery) => delivery.agent === "other.review/agent"), false);
  assert.equal(linkTrigger({ label: "Approved designs" }), "design.approved");
  assert.equal(linkTrigger({ trigger: "ticket.ready", label: "Approved designs" }), "ticket.ready");
});

test("a response goes back along its link, like the reverse link saved before responses", () => {
  const forward = DEFAULT_PROJECT_WORKFLOW.links.find((link) => link.from === "planning" && link.to === "engineering");
  assert.equal(forward?.response, "work.reported");
  const answered = routeWorkflowEvent(DEFAULT_PROJECT_WORKFLOW, { type: "work.reported", sourceNodeId: "engineering" });
  assert.deepEqual(answered.map((delivery) => [delivery.from?.id, delivery.to.id, delivery.response]), [["engineering", "planning", true]]);
  assert.deepEqual(
    routeWorkflowEvent(DEFAULT_PROJECT_WORKFLOW, { type: "work.reported" }).map((delivery) => delivery.to.id),
    ["planning"],
    "a report with no source still reaches the lead",
  );
  const legacy = ProjectWorkflowSchema.parse({
    ...DEFAULT_PROJECT_WORKFLOW,
    links: [
      { from: "planning", to: "engineering", trigger: "ticket.ready" },
      { from: "engineering", to: "planning", label: "Worker reports", trigger: "work.reported" },
    ],
  });
  assert.deepEqual(
    routeWorkflowEvent(legacy, { type: "work.reported", sourceNodeId: "engineering" }).map((delivery) => delivery.to.id),
    ["planning"],
    "a workflow saved with a separate return link still routes",
  );
  assert.throws(() => ProjectWorkflowSchema.parse({ ...DEFAULT_PROJECT_WORKFLOW, links: [{ from: "planning", to: "engineering", response: "Reports" }] }));
});

test("a node's options come from its container, and its values persist with defaults filled in", () => {
  const design = containers.find((entry) => entry.surface === "design")!;
  assert.deepEqual(design.options.map((option) => [option.id, option.kind, option.default]), [["directions", "number", 4]]);
  assert.deepEqual(nodeConfig({}, design), { directions: 4 });
  assert.deepEqual(nodeConfig({ config: { directions: 2, gone: true } }, design), { directions: 2 });
  assert.deepEqual(nodeConfig({ config: { directions: 40 } }, design), { directions: 4 }, "out of range is the default");
  const parsed = ProjectWorkflowSchema.parse({
    ...DEFAULT_PROJECT_WORKFLOW,
    nodes: DEFAULT_PROJECT_WORKFLOW.nodes.map((node) => (node.id === "design" ? { ...node, config: { directions: 2 } } : node)),
  });
  const delivered = routeWorkflowEvent(parsed, { type: "design.requested", sourceNodeId: "planning" });
  assert.deepEqual(delivered[0]?.config, { directions: 2 });
  const options = nodeOptions([
    { id: "mode", kind: "choice", title: "Mode", choices: ["fast", { value: "careful", title: "Careful" }], default: "careful" },
    { id: "mode", kind: "toggle" },
    { id: "strict", kind: "toggle", title: "Strict", default: true },
    { id: "Bad id", kind: "toggle" },
    { id: "empty", kind: "choice", choices: [] },
    { id: "range", kind: "number", min: 5, max: 1 },
  ]);
  assert.deepEqual(options.map((option) => [option.id, option.default]), [["mode", "careful"], ["strict", true]]);
  const plugin = containerFromContribution("acme.review", { id: "agent", kind: "node", title: "Review", capability: "review", options: [{ id: "strict", kind: "toggle" }] });
  assert.deepEqual(plugin?.options.map((option) => option.id), ["strict"]);
});

test("a container that does not subscribe does not receive the event", () => {
  const workflow = {
    ...DEFAULT_PROJECT_WORKFLOW,
    links: [{ from: "planning", to: "canvas", trigger: "ticket.ready" }],
  };
  assert.deepEqual(routeWorkflowEvent(workflow, { type: "ticket.ready", sourceNodeId: "planning" }), []);
});

test("the canvas takes design requests and sends approved designs on", () => {
  const canvas = containers.find((entry) => entry.surface === "canvas")!;
  assert.ok(canvas.subscribes.includes("design.requested"));
  assert.ok(canvas.emits.includes("design.approved"));
  const workflow = {
    ...DEFAULT_PROJECT_WORKFLOW,
    links: [
      { from: "planning", to: "canvas", trigger: "design.requested" },
      { from: "canvas", to: "engineering", trigger: "design.approved" },
    ],
  };
  const requested = routeWorkflowEvent(workflow, { type: "design.requested", sourceNodeId: "planning" });
  assert.deepEqual(requested.map((delivery) => [delivery.to.id, delivery.capability]), [["canvas", "canvas"]]);
  const approved = routeWorkflowEvent(workflow, { type: "design.approved", sourceNodeId: "canvas" });
  assert.deepEqual(approved.map((delivery) => [delivery.to.id, delivery.capability]), [["engineering", "engineering"]]);
});

test("a registered plugin container is leased from its contribution", () => {
  assert.throws(() => leaseChat("example.plugin/agent"), /No node container/);
  const container = containerFromContribution("example.plugin", {
    id: "agent",
    kind: "node",
    title: "Example",
    capability: "example",
    prompt: ["role.review"],
    workspace: "scratch",
    leaseSession: true,
    output: { kind: "json-file", file: "verdict.json", maxBytes: 65536 },
  });
  assert.ok(container);
  setNodeContainers([container]);
  try {
    const chat = leaseChat("example.plugin/agent");
    assert.equal(chat.surface, "example.plugin/agent");
    assert.deepEqual(chat.promptParts, ["role.review"]);
    assert.equal(chat.session, "harness-resume");
    assert.equal(chat.output?.file, "verdict.json");
    assert.equal(composePrompt(chat.promptParts).system, REVIEW_RULES);
  } finally {
    setNodeContainers([]);
  }
});
