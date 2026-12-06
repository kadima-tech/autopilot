import type { NodeTurnRequest, PluginHost, PluginStorage } from "@autopilot/plugin-api";
import { projectWorkflow, type ProjectWorkflowNode } from "@autopilot/contracts";
import type { Db } from "../../apps/plugin-host/src/db";
import { nodeTurnHarness } from "../../apps/plugin-host/src/domain/node-harness";
import type { DebtSource } from "./model";
import { rememberTurn } from "./store";

export interface DebtTurnDeps {
  db: Db;
  storage: PluginStorage;
  turns: NonNullable<PluginHost["turns"]> | undefined;
}

/** A project's node for this container, or null when the project has not opted in. */
export async function projectNode(db: Db, projectId: string, agent: string): Promise<ProjectWorkflowNode | null> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  return projectWorkflow(row?.configuration).workflow.nodes.find((node) => node.agent === agent) ?? null;
}

/**
 * Queue one debt turn on the node's own harness, else the project's worker
 * default, and remember where it came from so its result can be recorded. A
 * harness that cannot run is an error the caller reports; it never blocks
 * anything else.
 */
export async function queueDebtTurn(
  deps: DebtTurnDeps,
  request: Pick<NodeTurnRequest, "agent" | "projectId" | "workstreamId" | "projectTaskId" | "title" | "objective" | "instructions">,
  node: Pick<ProjectWorkflowNode, "harness"> | null,
  source: Omit<DebtSource, "turnId">,
): Promise<{ id: string }> {
  if (!deps.turns) throw new Error("This host cannot queue a technical debt turn.");
  const harness = await nodeTurnHarness(deps.db, request.projectId, node, "Technical debt");
  if ("error" in harness) throw new Error(harness.error);
  const queued = await deps.turns.enqueue({
    ...request,
    adapter: harness.adapter,
    ...(harness.model ? { model: harness.model } : {}),
    ...(harness.profileId ? { profileId: harness.profileId } : {}),
  });
  await rememberTurn(deps.storage, request.projectId, queued.id, { ...source, turnId: queued.id });
  return queued;
}
