import type { Db } from "../../apps/plugin-host/src/db";
import type { ProjectWorkflowNode } from "@autopilot/contracts";
import { SCANNER_AGENT } from "./ids";
import { SCANNER_INSTRUCTIONS } from "./prompts";
import { queueDebtTurn, type DebtTurnDeps } from "./turns";

/**
 * Start a codebase scan: one agent that reads the project's repositories on
 * its own, outside any ticket run. `scope` narrows it to an area. Returns why
 * it did not start instead of throwing.
 */
export async function startScan(
  deps: DebtTurnDeps & { db: Db },
  input: { projectId: string; scope?: string; node: Pick<ProjectWorkflowNode, "harness"> | null },
): Promise<{ queued: boolean; turnId?: string; reason?: string }> {
  try {
    const repos = await deps.db.rows<{ name: string; remote_url: string | null; default_branch: string }>(
      `select name, remote_url, default_branch from repos where project_id = $1 order by sort_order, id`,
      [input.projectId],
    );
    const readable = repos.filter((repo) => repo.remote_url);
    if (readable.length === 0) return { queued: false, reason: "The project has no repository with a remote to scan." };
    const scope = input.scope?.trim() ?? "";
    const queued = await queueDebtTurn(
      deps,
      {
        agent: SCANNER_AGENT,
        projectId: input.projectId,
        title: "Scan the codebase for technical debt",
        objective: [
          "Repositories:",
          ...readable.map((repo) => `- ${repo.name}: ${repo.remote_url} (branch ${repo.default_branch})`),
          scope ? `Scope: ${scope}` : "Scope: the whole codebase.",
        ].join("\n"),
        instructions: SCANNER_INSTRUCTIONS,
      },
      input.node,
      { kind: "scan", title: scope ? `Scan: ${scope}` : "Codebase scan" },
    );
    return { queued: true, turnId: queued.id };
  } catch (error) {
    return { queued: false, reason: error instanceof Error ? error.message : String(error) };
  }
}
