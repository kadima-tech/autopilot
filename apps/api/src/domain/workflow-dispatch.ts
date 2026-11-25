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

import { containersInEffect, projectWorkflow, routeWorkflowEvent, type WorkflowDelivery } from "@autopilot/contracts";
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

export async function deliverWorkflowEvent(db: Db, event: WorkflowPublish): Promise<WorkflowPublishResult> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [event.projectId]);
  const view = projectWorkflow(row?.configuration);
  const installed = await listPlugins(db);
  const containers = containersInEffect(
    installed.map((plugin) => ({
      id: plugin.manifest.id,
      contributes: plugin.manifest.contributes as unknown as Record<string, unknown>[],
    })),
  );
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
