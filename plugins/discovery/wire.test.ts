import assert from "node:assert/strict";
import test from "node:test";
import { containerFromContribution, routeWorkflowEvent } from "@autopilot/contracts";
import { readFileSync } from "node:fs";
import { prepareDiscoveryRun } from "../../apps/api/src/domain/discovery";
import { deliverWorkflowEvent, discoveryGate, type WorkflowPublishResult } from "../../apps/api/src/domain/workflow-dispatch";
import { openMemoryDb } from "../../apps/api/src/db/testing";
import { startBuiltinPlugins } from "../../apps/api/src/plugins/testing";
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
  assert.deepEqual(container?.subscribes, ["ticket.ready"]);
  assert.deepEqual(container?.emits, ["ticket.ready", "work.state_changed"]);
  const deliveries = routeWorkflowEvent(workflow, { type: "ticket.ready", sourceNodeId: "planning" }, [container!]);
  assert.equal(deliveries[0]?.capability, "discovery");
  assert.equal(deliveries[0]?.to.id, "discovery");
});

async function project() {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Queue','queue',$1::jsonb)`, [
    JSON.stringify({ workflow }),
  ]);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path) values ('repo_api','proj_1','api','/tmp/api'), ('repo_web','proj_1','web','/tmp/web')`,
  );
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order) values ('ptask_1','proj_1','Queue webhooks','Deliver through the queue.','planned',0)`,
  );
  return db;
}

test("ticket.ready from planning is judged and a ready package is offered to engineering", async () => {
  const db = await project();
  try {
    const offered = await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "ticket.ready",
      sourceNodeId: "planning",
      payload: { taskId: "ptask_1", repoId: "repo_api", actorId: "user_1", trigger: "board" },
    });
    const gate = discoveryGate(offered);
    assert.equal(gate.action, "start");
    if (gate.action === "start") assert.equal(gate.repoId, "repo_api");
    const stored = await db.one<{ discovery: { status: string; recommendation: string } }>(`select discovery from project_tasks where id = 'ptask_1'`);
    assert.equal(stored?.discovery.status, "proceed");
    assert.equal(stored?.discovery.recommendation, "proceed");
    const prepared = await prepareDiscoveryRun(db, "ptask_1", "ws_later");
    assert.equal(prepared.prompt, "", "engineering does not discover again once the node has judged");
    const again = await handleTicketReady(db, "proj_1", { taskId: "ptask_1", fromDiscovery: true, repoId: "repo_api" });
    assert.equal(again.passthrough, true);
  } finally {
    await db.close();
  }
});

test("red CI and an ambiguous repository stop the handoff, and a split names each repository", async () => {
  const db = await project();
  try {
    const red = await handleTicketReady(db, "proj_1", {
      taskId: "ptask_1",
      repoId: "repo_api",
      signals: [{ repoId: "repo_api", ci: "red" }],
    });
    assert.equal(red.verdict, "blocked");
    assert.equal(red.delivery.deliveries[0]?.trigger, "work.state_changed");
    assert.equal(red.delivery.deliveries[0]?.to.id, "planning");
    assert.equal(discoveryGate({ legacy: false, deliveries: [{ trigger: "ticket.ready", from: null, to: workflow.nodes[1]!, agent: DISCOVERY_AGENT, capability: "discovery" }], results: [red] }).action, "stop");

    const ambiguous = await handleTicketReady(db, "proj_1", { taskId: "ptask_1" });
    assert.equal(ambiguous.verdict, "needs_human");
    const row = await db.one<{ discovery: { status: string } }>(`select discovery from project_tasks where id = 'ptask_1'`);
    assert.equal(row?.discovery.status, "needs_human");

    const split = await handleTicketReady(db, "proj_1", {
      taskId: "ptask_1",
      touches: [
        { repoId: "repo_api", summary: "The job.", dependsOnRepoIds: [] },
        { repoId: "repo_web", summary: "The form.", dependsOnRepoIds: [] },
      ],
    });
    assert.equal(split.verdict, "split");
    assert.equal(split.delivery.deliveries[0]?.trigger, "work.state_changed");
    const packages = await db.one<{ discovery: { status: string; packages: Array<{ repoName?: string }> } }>(
      `select discovery from project_tasks where id = 'ptask_1'`,
    );
    assert.equal(packages?.discovery.status, "split_proposed");
    assert.deepEqual(
      packages?.discovery.packages.map((pkg) => pkg.repoName),
      ["api", "web"],
    );
  } finally {
    await db.close();
  }
});

test("a project that has not saved a workflow does not invent a discovery route", async () => {
  const db = await openMemoryDb();
  try {
    await db.rows(`insert into projects (id, name, slug) values ('proj_1','Queue','queue')`);
    const offered = await deliverWorkflowEvent(db, { projectId: "proj_1", type: "ticket.ready", payload: { taskId: "ptask_1" } });
    assert.equal(offered.legacy, true);
    assert.equal(discoveryGate(offered).action, "passthrough");
  } finally {
    await db.close();
  }
});

test("discovery that is ready with nowhere to go does not count as a start", () => {
  const offered: WorkflowPublishResult = {
    legacy: false,
    deliveries: [
      {
        trigger: "ticket.ready",
        from: workflow.nodes[0]!,
        to: workflow.nodes[1]!,
        agent: DISCOVERY_AGENT,
        capability: "discovery",
      },
    ],
    results: [
      {
        verdict: "ready",
        headline: "Ready.",
        repoId: "repo_api",
        delivery: { legacy: false, deliveries: [], results: [] },
      },
    ],
  };
  const gate = discoveryGate(offered);
  assert.equal(gate.action, "stop");
  if (gate.action === "stop") assert.match(gate.error, /no link that carries ticket.ready/);
});
