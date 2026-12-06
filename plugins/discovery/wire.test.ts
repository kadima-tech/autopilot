import assert from "node:assert/strict";
import test from "node:test";
import { builtinNodeContainers, containerFromContribution, routeWorkflowEvent } from "@autopilot/contracts";
import { readFileSync } from "node:fs";
import { approvedDesignReachesEngineering } from "../../apps/plugin-host/src/domain/design-handoff";
import { prepareDiscoveryRun } from "../../apps/plugin-host/src/domain/discovery";
import { deliverWorkflowEvent, discoveryGate, type WorkflowPublishResult } from "../../apps/plugin-host/src/domain/workflow-dispatch";
import { openMemoryDb } from "../../apps/plugin-host/src/db/testing";
import { startBuiltinPlugins } from "../../apps/plugin-host/src/plugins/testing";
import "../../apps/plugin-host/src/domain/discovery-lead";
import { DISCOVERY_AGENT } from "./assess";
import { handleTicketReady, onDiscoveryResult } from "./handle";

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

async function finish(db: Awaited<ReturnType<typeof project>>, output: Record<string, unknown>) {
  const turn = await db.one<{ id: string }>(`select id from node_turns order by created_at desc limit 1`);
  assert.ok(turn);
  return onDiscoveryResult(db, {
    turnId: turn!.id,
    projectId: "proj_1",
    agent: DISCOVERY_AGENT,
    workstreamId: null,
    status: "completed",
    summary: "Inspected.",
    error: null,
    output,
  });
}

test("ticket.ready queues a discovery turn, and the worker's JSON is offered to engineering", async () => {
  const db = await project();
  try {
    const offered = await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "ticket.ready",
      sourceNodeId: "planning",
      payload: { taskId: "ptask_1", actorId: "user_1", trigger: "board" },
    });
    const gate = discoveryGate(offered);
    assert.equal(gate.action, "stop");
    if (gate.action === "stop") assert.match(gate.error, /inspecting/);
    const queued = await db.one<{ adapter: string; title: string }>(`select adapter, title from node_turns`);
    assert.equal(queued?.adapter, "scripted");
    assert.match(queued?.title ?? "", /Queue webhooks/);

    const judged = await finish(db, {
      summary: "The queue is local to api.",
      inspected: ["repository api"],
      repoId: "repo_api",
      signals: [{ repoId: "repo_api", ci: "red" }],
    });
    assert.equal(judged?.verdict, "ready");
    assert.equal(judged?.delivery.deliveries[0]?.capability, "engineering");
    const stored = await db.one<{ discovery: { status: string; risks: string[] } }>(`select discovery from project_tasks where id = 'ptask_1'`);
    assert.equal(stored?.discovery.status, "proceed");
    assert.ok(stored?.discovery.risks.some((risk) => /red/.test(risk)));
    const prepared = await prepareDiscoveryRun(db, "ptask_1", "ws_later");
    assert.equal(prepared.prompt, "");
    const again = await handleTicketReady(db, "proj_1", { taskId: "ptask_1", fromDiscovery: true, repoId: "repo_api" });
    assert.ok("passthrough" in again && again.passthrough);
  } finally {
    await db.close();
  }
});

test("a split from the discovery turn is created by the lead, and an ambiguous package needs a person", async () => {
  const db = await project();
  try {
    await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "ticket.ready",
      sourceNodeId: "planning",
      payload: { taskId: "ptask_1", actorId: "user_1", trigger: "board" },
    });
    const ambiguous = await finish(db, { summary: "It could be either repository.", inspected: ["both"] });
    assert.equal(ambiguous?.verdict, "needs_human");
    const waiting = await db.one<{ discovery: { status: string } }>(`select discovery from project_tasks where id = 'ptask_1'`);
    assert.equal(waiting?.discovery.status, "needs_human");

    await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "ticket.ready",
      sourceNodeId: "planning",
      payload: { taskId: "ptask_1", actorId: "user_1", trigger: "board" },
    });
    const split = await finish(db, {
      summary: "The job and the form are separate.",
      inspected: ["api", "web"],
      touches: [
        { repoId: "repo_api", summary: "The job.", dependsOnRepoIds: [] },
        { repoId: "repo_web", summary: "The form.", dependsOnRepoIds: [] },
      ],
    });
    assert.equal(split?.verdict, "split");
    assert.equal(split?.delivery.deliveries[0]?.to.id, "planning");
    const tasks = await db.rows<{ title: string; status: string }>(`select title, status from project_tasks order by created_at`);
    assert.equal(tasks.length, 3);
    assert.deepEqual(
      tasks.slice(1).map((task) => task.title),
      ["Queue webhooks · api", "Queue webhooks · web"],
    );
    assert.ok(tasks.slice(1).every((task) => task.status === "backlog"));
    const parent = await db.one<{ discovery: { status: string; decision: { decidedBy: string } } }>(
      `select discovery from project_tasks where id = 'ptask_1'`,
    );
    assert.equal(parent?.discovery.status, "split_recorded");
    assert.equal(parent?.discovery.decision.decidedBy, "Project lead");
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

test("a discovery turn that failed (an unassigned harness) is not a decision: the next engineering run discovers again", async () => {
  const db = await project();
  try {
    await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "ticket.ready",
      sourceNodeId: "planning",
      payload: { taskId: "ptask_1", actorId: "user_1", trigger: "board" },
    });
    const turn = await db.one<{ id: string }>(`select id from node_turns order by created_at desc limit 1`);
    const failed = await onDiscoveryResult(db, {
      turnId: turn!.id,
      projectId: "proj_1",
      agent: DISCOVERY_AGENT,
      workstreamId: null,
      status: "failed",
      summary: "",
      error: "Claude Code is not assigned to this project; choose one in its Harnesses tab.",
      output: null,
    });
    assert.equal(failed?.verdict, "needs_human");
    const waiting = await db.one<{ discovery: { status: string; failed?: boolean } }>(`select discovery from project_tasks where id = 'ptask_1'`);
    assert.equal(waiting?.discovery.status, "needs_human");
    assert.equal(waiting?.discovery.failed, true, "a failed turn is kept apart from a question for a person");

    const prepared = await prepareDiscoveryRun(db, "ptask_1", "ws_later");
    assert.doesNotMatch(prepared.prompt, /Discovery is open/, "no decision is waiting, so the brief must not say one is");
    assert.match(prepared.prompt, /Discovery comes first/);
    assert.equal(prepared.attention, null);
    const now = await db.one<{ discovery: { status: string; workstreamId: string } }>(`select discovery from project_tasks where id = 'ptask_1'`);
    assert.equal(now?.discovery.status, "discovering");
    assert.equal(now?.discovery.workstreamId, "ws_later");
  } finally {
    await db.close();
  }
});

test("approaches that differ are offered as options: the ticket waits for the user's choice and nothing reaches engineering", async () => {
  const db = await project();
  try {
    await db.rows(`update project_tasks set objective = $1 where id = 'ptask_1'`, [
      'Deliver through the queue.\n\n## Constraints you stated\n- "No database operations by hand"',
    ]);
    await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "ticket.ready",
      sourceNodeId: "planning",
      payload: { taskId: "ptask_1", actorId: "user_1", trigger: "board" },
    });
    const options = [
      { title: "Backfill by hand", changes: "Adds the queue; old rows are moved once.", manualSteps: ["Run the backfill SQL"], size: "small", violates: ["no database operations by hand"] },
      { title: "Backfill in a migration", changes: "Adds the queue and a migration that moves old rows.", manualSteps: [], repositories: ["api"], size: "medium", risk: "A long migration." },
    ];
    const judged = await finish(db, { summary: "Old rows must move to the queue.", inspected: ["api"], repoId: "repo_api", options });
    assert.equal(judged?.verdict, "options");
    assert.equal(
      judged?.delivery.deliveries.some((delivery) => delivery.capability === "engineering"),
      false,
      "nothing starts until the user chooses",
    );
    const stored = await db.one<{ discovery: Record<string, any> }>(`select discovery from project_tasks where id = 'ptask_1'`);
    assert.equal(stored?.discovery.status, "options_proposed");
    assert.equal(stored?.discovery.recommendation, "options");
    assert.equal(stored?.discovery.options.length, 2);
    assert.deepEqual(stored?.discovery.options[0].violates, ["No database operations by hand"], "quoted as the ticket states it");
    assert.deepEqual(stored?.discovery.constraints, ["No database operations by hand"]);
    // An engineering run started anyway is told the choice is open and waits.
    const prepared = await prepareDiscoveryRun(db, "ptask_1", "ws_later");
    assert.match(prepared.prompt, /Approaches to choose from:\n1\. Backfill by hand \(Small\)/);

    // One approach alone is no choice: the package is judged as if none were listed.
    await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "ticket.ready",
      sourceNodeId: "planning",
      payload: { taskId: "ptask_1", actorId: "user_1", trigger: "board" },
    });
    const single = await finish(db, { summary: "Old rows must move to the queue.", inspected: ["api"], repoId: "repo_api", options: [options[1]] });
    assert.equal(single?.verdict, "ready");
  } finally {
    await db.close();
  }
});
