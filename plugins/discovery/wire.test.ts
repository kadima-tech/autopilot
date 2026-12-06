import assert from "node:assert/strict";
import test from "node:test";
import { builtinNodeContainers, containerFromContribution, routeWorkflowEvent } from "@autopilot/contracts";
import { readFileSync } from "node:fs";
import { approvedDesignReachesEngineering } from "../../apps/plugin-host/src/domain/design-handoff";
import { deliverWorkflowEvent, discoveryGate, type WorkflowPublishResult } from "../../apps/plugin-host/src/domain/workflow-dispatch";
import { openMemoryDb } from "../../apps/plugin-host/src/db/testing";
import { startBuiltinPlugins } from "../../apps/plugin-host/src/plugins/testing";
import { DISCOVERY_AGENT } from "./assess";
import { handleTicketReady } from "./handle";

const manifest = JSON.parse(readFileSync(new URL("./plugin.json", import.meta.url), "utf8")) as {
  id: string;
  contributes: Record<string, unknown>[];
};

const workflow = {
  version: 1 as const,
  name: "With discovery",
  description: "",
  entry: "planning",
  nodes: [
    { id: "planning", title: "Planning", plugin: "autopilot.planning", view: "autopilot.planning/view", agent: "autopilot.planning/pm", order: 0, lead: true },
    { id: "discovery", title: "Discovery", plugin: "autopilot.discovery", view: "autopilot.planning/view", agent: DISCOVERY_AGENT, order: 1, lead: false },
    { id: "engineering", title: "Engineering", plugin: "autopilot.engineering", view: "autopilot.engineering/view", agent: "autopilot.engineering/agent", order: 2, lead: false },
  ],
  links: [
    { from: "planning", to: "discovery", trigger: "ticket.ready" },
    { from: "discovery", to: "engineering", trigger: "ticket.ready" },
    { from: "discovery", to: "planning", trigger: "work.state_changed" },
  ],
};

test("the manifest is a discovery container and is not a built-in catalog entry", () => {
  const container = containerFromContribution(manifest.id, manifest.contributes[0]!);
  assert.equal(container?.id, DISCOVERY_AGENT);
  assert.equal(container?.capability, "discovery");
  assert.deepEqual(container?.subscribes, ["ticket.ready", "design.approved"]);
  assert.deepEqual(container?.emits, ["ticket.ready", "work.state_changed"]);
  assert.deepEqual(container?.prompt, ["role.discovery"]);
  assert.equal(container?.output?.file, "discovery.json");
  const deliveries = routeWorkflowEvent(workflow, { type: "ticket.ready", sourceNodeId: "planning" }, [container!]);
  assert.equal(deliveries[0]?.capability, "discovery");
  assert.equal(deliveries[0]?.to.id, "discovery");
});

test("an approved design can go to discovery, and reaches engineering only through discovery's ticket.ready", () => {
  const container = containerFromContribution(manifest.id, manifest.contributes[0]!)!;
  const containers = [...builtinNodeContainers(), container];
  const design = { id: "design", title: "Design", plugin: "autopilot.design", view: "autopilot.design/view", agent: "autopilot.design/agent", order: 3, lead: false };
  const throughDiscovery = {
    ...workflow,
    nodes: [...workflow.nodes, design],
    links: [...workflow.links, { from: "planning", to: "design", trigger: "design.requested" }, { from: "design", to: "discovery", trigger: "design.approved" }],
  };
  const deliveries = routeWorkflowEvent(throughDiscovery, { type: "design.approved", sourceNodeId: "design" }, containers);
  assert.deepEqual(
    deliveries.map((delivery) => [delivery.to.id, delivery.capability]),
    [["discovery", "discovery"]],
  );
  assert.equal(approvedDesignReachesEngineering(throughDiscovery, "design", containers), true);

  const deadEnd = { ...throughDiscovery, links: throughDiscovery.links.filter((link) => !(link.from === "discovery" && link.to === "engineering")) };
  assert.equal(approvedDesignReachesEngineering(deadEnd, "design", containers), false, "discovery without a line on to engineering does not hand the design over");
});

async function project(configuration: Record<string, unknown> = { workflow, planning: { workerAdapter: "scripted" } }) {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Queue','queue',$1::jsonb)`, [
    JSON.stringify(configuration),
  ]);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path) values ('repo_api','proj_1','api','/tmp/api'), ('repo_web','proj_1','web','/tmp/web')`,
  );
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order) values ('ptask_1','proj_1','Queue webhooks','Deliver through the queue.','planned',0)`,
  );
  return db;
}

/** The workflow with the discovery node's own harness choice. */
function withDiscoveryHarness(harness: Record<string, unknown>) {
  return { ...workflow, nodes: workflow.nodes.map((node) => (node.id === "discovery" ? { ...node, harness } : node)) };
}

test("the harness chosen on the discovery node runs the turn, over the project worker default", async () => {
  const db = await project({ workflow: withDiscoveryHarness({ adapter: "scripted" }), planning: { workerAdapter: "claude" } });
  try {
    const receipt = await handleTicketReady(db, "proj_1", { taskId: "ptask_1" }, { enqueue: async (request) => {
      assert.equal(request.adapter, "scripted");
      return { id: "turn_1" };
    } });
    assert.ok("pending" in receipt, JSON.stringify(receipt));
  } finally {
    await db.close();
  }
});

test("an unavailable harness chosen on the node fails visibly and queues nothing", async () => {
  const db = await project({ workflow: withDiscoveryHarness({ adapter: "claude", model: "opus" }), planning: { workerAdapter: "scripted" } });
  try {
    let queued = false;
    const receipt = await handleTicketReady(db, "proj_1", { taskId: "ptask_1" }, { enqueue: async () => {
      queued = true;
      return { id: "turn_1" };
    } });
    assert.equal(queued, false, "the project worker default is not used in its place");
    assert.ok("verdict" in receipt);
    if ("verdict" in receipt) {
      assert.equal(receipt.verdict, "needs_human");
      assert.match(receipt.headline, /^Discovery's harness cannot run: /);
    }
  } finally {
    await db.close();
  }
});

test("with no node choice and no project default, discovery says what to set instead of picking a harness", async () => {
  const db = await project({ workflow });
  try {
    const receipt = await handleTicketReady(db, "proj_1", { taskId: "ptask_1" }, { enqueue: async () => assert.fail("nothing is queued") });
    assert.ok("verdict" in receipt);
    if ("verdict" in receipt) {
      assert.equal(receipt.verdict, "needs_human");
      assert.match(receipt.headline, /choose one for this step on the workflow screen, or set the project worker default/);
    }
  } finally {
    await db.close();
  }
});

test("the default workflow does not send ticket.ready to discovery", async () => {
  const db = await openMemoryDb();
  try {
    await db.rows(`insert into projects (id, name, slug) values ('proj_1','Queue','queue')`);
    const offered = await deliverWorkflowEvent(db, { projectId: "proj_1", type: "ticket.ready", payload: { taskId: "ptask_1" } });
    assert.equal(offered.deliveries.some((delivery) => delivery.capability === "discovery"), false);
    assert.equal(discoveryGate(offered).action, "passthrough");
  } finally {
    await db.close();
  }
});

test("discovery that is ready with nowhere to go does not count as a start", () => {
  const offered: WorkflowPublishResult = {
    deliveries: [
      {
        trigger: "ticket.ready",
        from: workflow.nodes[0]!,
        to: workflow.nodes[1]!,
        agent: DISCOVERY_AGENT,
        capability: "discovery",
        config: {},
        response: false,
      },
    ],
    results: [
      {
        verdict: "ready",
        headline: "Ready.",
        repoId: "repo_api",
        delivery: { deliveries: [], results: [] },
      },
    ],
  };
  const gate = discoveryGate(offered);
  assert.equal(gate.action, "stop");
  if (gate.action === "stop") assert.match(gate.error, /no link that carries ticket.ready/);
});

test("a discovery turn still in flight holds the start", () => {
  const offered: WorkflowPublishResult = {
    deliveries: [
      {
        trigger: "ticket.ready",
        from: workflow.nodes[0]!,
        to: workflow.nodes[1]!,
        agent: DISCOVERY_AGENT,
        capability: "discovery",
        config: {},
        response: false,
      },
    ],
    results: [{ pending: true, headline: "Discovery is inspecting this package. Engineering starts when it finishes." }],
  };
  const gate = discoveryGate(offered);
  assert.equal(gate.action, "stop");
  if (gate.action === "stop") assert.match(gate.error, /inspecting/);
});

test("a start with no link carrying ticket.ready to engineering is stopped and explained", async () => {
  const db = await openMemoryDb();
  try {
    const noEngineering = {
      ...workflow,
      nodes: workflow.nodes.filter((node) => node.id !== "discovery" && node.id !== "engineering"),
      links: [],
    };
    await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Queue','queue',$1::jsonb)`, [
      JSON.stringify({ workflow: noEngineering }),
    ]);
    const offered = await deliverWorkflowEvent(db, { projectId: "proj_1", type: "ticket.ready", payload: { taskId: "ptask_1" } });
    const gate = discoveryGate(offered);
    assert.equal(gate.action, "stop");
    if (gate.action === "stop") assert.match(gate.error, /Engineering node/);
  } finally {
    await db.close();
  }
});

