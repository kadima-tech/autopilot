/*
 * Deliver one workflow event along the project's links.
 *
 * A project that has not saved a workflow uses the default, so today's
 * routes keep running. A saved workflow is used as stored. An event with
 * no matching link is delivered to the entry node, the Project Lead.
 *
 * Containers plugins contributed are included, so a node receives an event
 * only when it subscribes to that type.
 */

import {
  containersInEffect,
  projectWorkflow,
  routeWorkflowEvent,
  workflowEntry,
  type NodeContainer,
  type WorkflowDelivery,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { listPlugins } from "./workspace";
import { workflowHandlers, type WorkflowDispatchContext } from "./workflow-hooks";

export interface WorkflowPublish {
  projectId: string;
  type: string;
  sourceNodeId?: string | null;
  payload: Record<string, unknown>;
}

export interface WorkflowPublishResult {
  deliveries: WorkflowDelivery[];
  results: unknown[];
}

/** Built-in containers plus every node contribution of a plugin in effect. */
export async function workflowContainers(db: Db): Promise<NodeContainer[]> {
  const plugins = await listPlugins(db);
  return containersInEffect(
    plugins.map((plugin) => ({
      id: plugin.manifest.id,
      contributes: plugin.manifest.contributes as unknown as Record<string, unknown>[],
    })),
  );
}

/** The Project Lead, whether the workflow was saved or is the default. */
export async function workflowEntryNodeId(db: Db, projectId: string): Promise<string | null> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  const view = projectWorkflow(row?.configuration);
  return workflowEntry(view.workflow)?.id ?? null;
}

let delegate: ((event: WorkflowPublish) => Promise<WorkflowPublishResult>) | null = null;

/**
 * Deliver every event through `deliver` instead: the plugin host process
 * hands the events its plugins emit to the Rust server, which runs the
 * built-in containers' handlers (`apps/server/src/domain/workflow_dispatch.rs`).
 */
export function setWorkflowDelivery(deliver: ((event: WorkflowPublish) => Promise<WorkflowPublishResult>) | null): void {
  delegate = deliver;
}

export async function deliverWorkflowEvent(db: Db, event: WorkflowPublish): Promise<WorkflowPublishResult> {
  if (delegate) return delegate(event);
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [event.projectId]);
  const view = projectWorkflow(row?.configuration);
  const containers = await workflowContainers(db);
  const deliveries = routeWorkflowEvent(view.workflow, { type: event.type, sourceNodeId: event.sourceNodeId }, containers);
  const results: unknown[] = [];
  for (const delivery of deliveries) {
    if (!delivery.agent) continue;
    for (const handler of workflowHandlers(delivery.agent, event.type)) {
      const ctx: WorkflowDispatchContext = { db, projectId: event.projectId, payload: event.payload, delivery };
      results.push(await handler.handle(ctx));
    }
  }
  return { deliveries, results };
}

const DISCOVERY_VERDICTS = ["ready", "split", "options", "blocked", "needs_human"] as const;

interface DiscoveryJudgement {
  verdict: (typeof DISCOVERY_VERDICTS)[number];
  headline: string;
  repoId: string | null;
  delivery?: { deliveries?: Array<{ capability?: string | null }> };
}

function asJudgement(result: unknown): DiscoveryJudgement | null {
  if (!result || typeof result !== "object") return null;
  const row = result as Record<string, unknown>;
  if (row.passthrough === true || row.pending === true) return null;
  if (typeof row.verdict !== "string" || !(DISCOVERY_VERDICTS as readonly string[]).includes(row.verdict)) return null;
  if (typeof row.headline !== "string" || !row.headline.trim()) return null;
  const delivery = row.delivery && typeof row.delivery === "object" ? (row.delivery as DiscoveryJudgement["delivery"]) : undefined;
  return {
    verdict: row.verdict as DiscoveryJudgement["verdict"],
    headline: row.headline.trim(),
    repoId: typeof row.repoId === "string" && row.repoId ? row.repoId : null,
    delivery,
  };
}

function asPending(result: unknown): string | null {
  if (!result || typeof result !== "object") return null;
  const row = result as Record<string, unknown>;
  if (row.pending !== true) return null;
  return typeof row.headline === "string" && row.headline.trim() ? row.headline.trim() : "Discovery is inspecting this package.";
}

/**
 * What a start should do after `ticket.ready` was delivered.
 *
 * Only a container whose capability is `discovery` changes the start. Any
 * plugin may provide that capability. No such delivery means the start
 * continues. A pending judgement means an agent turn is in flight.
 */
export function discoveryGate(
  offered: WorkflowPublishResult,
): { action: "start"; repoId: string | null } | { action: "stop"; error: string } | { action: "passthrough" } {
  if (!offered.deliveries.some((delivery) => delivery.capability === "discovery")) {
    // The workflow is what the user drew: without a link that carries
    // ticket.ready to an engineering node there is no engineering to start.
    if (!offered.deliveries.some((delivery) => delivery.capability === "engineering")) {
      return {
        action: "stop",
        error: "This project's workflow has no link that carries ticket.ready to an Engineering node, so engineering does not start. In Workflow, add an Engineering node and link it from Planning.",
      };
    }
    return { action: "passthrough" };
  }
  const pending = offered.results.map(asPending).find((headline): headline is string => headline != null);
  if (pending) return { action: "stop", error: pending };
  const judged = offered.results.map(asJudgement).find((item): item is DiscoveryJudgement => item != null);
  if (!judged) return { action: "stop", error: "Discovery received this ticket and did not judge it." };
  if (judged.verdict !== "ready") return { action: "stop", error: judged.headline };
  const reached = judged.delivery?.deliveries?.some((delivery) => delivery.capability === "engineering") === true;
  if (!reached) {
    return {
      action: "stop",
      error: "Discovery is ready for engineering, and this workflow has no link that carries ticket.ready to an engineering node.",
    };
  }
  return { action: "start", repoId: judged.repoId };
}

/** The node a project lists for one container, so an event it emits names its source. */
export async function workflowNodeIdForAgent(db: Db, projectId: string, agent: string): Promise<string | undefined> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  return projectWorkflow(row?.configuration).workflow.nodes.find((node) => node.agent === agent)?.id;
}
