import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  DEFAULT_PROJECT_WORKFLOW,
  PluginManifest,
  ProjectWorkflowSchema,
  containerFromContribution,
  containersInEffect,
  routeWorkflowEvent,
} from "@autopilot/contracts";
import { openMemoryDb } from "../../apps/plugin-host/src/db/testing";
import { deliverWorkflowEvent } from "../../apps/plugin-host/src/domain/workflow-dispatch";
import { startBuiltinPlugins } from "../../apps/plugin-host/src/plugins/testing";
import { REVIEW_AGENT, REVIEW_CAPABILITY, REVIEW_EMITS, REVIEW_SUBSCRIBES } from "./events";

const manifest = PluginManifest.parse(JSON.parse(readFileSync(new URL("./plugin.json", import.meta.url), "utf8")));

test("the review container is opt-in: capability review, no screen, and not in the preset", () => {
  const container = containerFromContribution(manifest.id, manifest.contributes[0] as unknown as Record<string, unknown>);
  assert.ok(container);
  assert.equal(container.id, REVIEW_AGENT);
  assert.equal(container.capability, REVIEW_CAPABILITY);
  assert.equal(container.view, undefined);
  assert.deepEqual(container.subscribes, [...REVIEW_SUBSCRIBES]);
  assert.deepEqual(container.emits, [...REVIEW_EMITS]);
  assert.deepEqual(container.prompt, ["role.review"]);
  assert.equal(container.workspace, "scratch");
  assert.equal(container.leaseSession, true);
  assert.equal(container.output?.file, "verdict.json");
  assert.equal(DEFAULT_PROJECT_WORKFLOW.nodes.some((node) => node.plugin === "autopilot.review"), false);
});

test("a link delivers only the events the container subscribes to", () => {
  const containers = containersInEffect([{ id: manifest.id, contributes: manifest.contributes as unknown as Record<string, unknown>[] }]);
  const workflow = ProjectWorkflowSchema.parse({
    version: 1,
    name: "Mine",
    nodes: [
      { id: "planning", title: "Planning", plugin: "autopilot.planning", view: "autopilot.planning/view", agent: "autopilot.planning/pm", order: 0, lead: true },
      { id: "review", title: "Review", plugin: "autopilot.review", agent: REVIEW_AGENT, order: 4, lead: false },
    ],
    links: [
      { from: "planning", to: "review", trigger: "pr.opened" },
      { from: "planning", to: "review", trigger: "ticket.ready" },
    ],
  });
  assert.equal(routeWorkflowEvent(workflow, { type: "pr.opened" }, containers)[0]?.agent, REVIEW_AGENT);
  assert.equal(routeWorkflowEvent(workflow, { type: "ticket.ready" }, containers).length, 0);
});

test("a saved project receives pr.opened on the review node, and an unset project does not", async () => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const workflow = {
    version: 1,
    name: "Mine",
    nodes: [
      { id: "planning", title: "Planning", plugin: "autopilot.planning", view: "autopilot.planning/view", agent: "autopilot.planning/pm", order: 0, lead: true },
      { id: "review", title: "Review", plugin: "autopilot.review", agent: REVIEW_AGENT, order: 4, lead: false },
    ],
    links: [
      { from: "planning", to: "review", trigger: "pr.opened" },
      { from: "planning", to: "review", trigger: "ci.status_changed" },
      { from: "review", to: "planning", trigger: "work.state_changed" },
    ],
  };
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_review', 'Review', 'review', $1::jsonb)`, [
    JSON.stringify({ workflow }),
  ]);
  await db.rows(`insert into projects (id, name, slug) values ('proj_unset', 'Unset', 'unset')`);

  const opened = await deliverWorkflowEvent(db, {
    projectId: "proj_review",
    type: "pr.opened",
    payload: { id: "pr_1", paths: ["README.md"] },
  });
  assert.equal(opened.deliveries.length, 1);
  assert.equal(opened.deliveries[0]?.agent, REVIEW_AGENT);
  const decision = opened.results[0] as { state?: string; merge?: boolean; summary?: string };
  // No pull request number is on the event, so the forge read fails closed to a person.
  assert.equal(decision.state, "human_review");
  assert.equal(decision.merge, false);
  assert.match(decision.summary ?? "", /person/);

  const ignored = await deliverWorkflowEvent(db, {
    projectId: "proj_review",
    type: "ticket.ready",
    payload: { id: "pr_1", paths: ["README.md"] },
  });
  // No link carries ticket.ready, so it falls back to the entry and not the review node.
  assert.deepEqual(
    ignored.deliveries.map((delivery) => delivery.agent),
    ["autopilot.planning/pm"],
  );

  const unset = await deliverWorkflowEvent(db, {
    projectId: "proj_unset",
    type: "pr.opened",
    payload: { id: "pr_1", paths: ["README.md"] },
  });
  assert.equal(unset.deliveries.some((delivery) => delivery.agent === REVIEW_AGENT), false);
  assert.equal(unset.results.some((result) => !!result && typeof result === "object" && "state" in result && (result as { state?: string }).state === "agent_review"), false);
  await db.close();
});
