/*
 * Deliver one workflow event along the project's links.
 *
 * A project that has not saved a workflow uses the default, so today's
 * routes keep running. A saved workflow is used as stored. An event with
 * no matching link is delivered to the entry node, the Project Lead.
 */

import { projectWorkflow, routeWorkflowEvent, type WorkflowDelivery } from "@autopilot/contracts";
import type { Db } from "../db";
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
  const deliveries = routeWorkflowEvent(view.workflow, { type: event.type, sourceNodeId: event.sourceNodeId });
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
