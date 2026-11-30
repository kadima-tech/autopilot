/*
 * The harness a workflow plugin step's agent turn is queued on.
 *
 * The step's own choice from the workflow screen wins; without one it runs on
 * the project worker default (`nodeHarnessChoice`). Either is checked the way
 * a ticket's worker choice is (`checkWorkerChoice`): a harness that no online
 * computer offers, the project does not allow, or that has no account comes
 * back as an error the step reports, never as a quiet switch to another
 * harness and never as a turn nobody can claim.
 */

import {
  nodeHarnessChoice,
  nodeHarnessMissing,
  projectHarnessPolicy,
  type NodeHarnessSource,
  type ProjectWorkflowNode,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { effectiveConfiguration } from "./app-settings";
import { checkWorkerChoice, taskWorkerAvailability } from "./task-worker";

export interface NodeTurnHarness {
  adapter: string;
  model?: string;
  profileId?: string;
  source: NodeHarnessSource;
}

/** `step` names the step in the error, such as "Review". */
export async function nodeTurnHarness(
  db: Db,
  projectId: string,
  node: Pick<ProjectWorkflowNode, "harness"> | null | undefined,
  step: string,
): Promise<NodeTurnHarness | { error: string }> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  if (!row) return { error: `${step} cannot find this project.` };
  const policy = projectHarnessPolicy(await effectiveConfiguration(db, row.configuration));
  const choice = nodeHarnessChoice(node, row.configuration, policy);
  if (!choice) return { error: nodeHarnessMissing(step) };
  const checked = checkWorkerChoice(choice, policy, await taskWorkerAvailability(db));
  if ("error" in checked) {
    const whose = choice.source === "node" ? `${step}'s harness` : `The project worker default ${step} uses`;
    return { error: `${whose} cannot run: ${checked.error}` };
  }
  const profileId = choice.profileId ?? policy.harnessAccounts[choice.adapter];
  return {
    adapter: checked.adapter,
    ...(checked.model ? { model: checked.model } : {}),
    ...(profileId ? { profileId } : {}),
    source: choice.source,
  };
}
