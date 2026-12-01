/**
 * The Project Lead acts on a discovery split.
 *
 * `work.state_changed` with verdict `split` is the proposal. This handler
 * runs for the planning container. It creates the child tickets and does not
 * start them. With verdict `blocked` it asks the user for what the blockers
 * name (a repository to link, a value to supply) before the ticket starts.
 * It does not name the plugin that emitted the event.
 */

import { builtinNodeContainers } from "@autopilot/contracts";
import type { DiscoveryPackage } from "@autopilot/contracts/discovery";
import type { Db } from "../db";
import { decideDiscovery } from "./discovery";
import { requestForTicket, requestsOf } from "./discovery-requests";
import { newId } from "./ids";
import { registerWorkflowHandler } from "./workflow-hooks";

const PLANNING = builtinNodeContainers().find((container) => container.surface === "planning")?.id ?? "autopilot.planning/pm";

function packagesOf(value: unknown): DiscoveryPackage[] {
  if (!Array.isArray(value)) return [];
  const packages: DiscoveryPackage[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object") continue;
    const row = item as { title?: unknown; risk?: unknown; repoId?: unknown; repoName?: unknown };
    const title = typeof row.title === "string" ? row.title.trim() : "";
    const risk = typeof row.risk === "string" ? row.risk.trim() : "";
    if (!title || !risk) continue;
    packages.push({
      title,
      risk,
      ...(typeof row.repoId === "string" && row.repoId ? { repoId: row.repoId } : {}),
      ...(typeof row.repoName === "string" && row.repoName ? { repoName: row.repoName } : {}),
    });
  }
  return packages;
}

async function createPackage(db: Db, task: Record<string, unknown>, pkg: DiscoveryPackage): Promise<string | null> {
  const id = newId("ptask");
  const order = await db.one<{ n: number }>(
    `select coalesce(max(sort_order), 0) + 1 as n from project_tasks where project_id = $1 and status = 'backlog'`,
    [task.project_id],
  );
  const repo = pkg.repoName ? `\n\nRepository: ${pkg.repoName}` : "";
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, kind)
     values ($1,$2,$3,$4,'backlog',$5,'feature')`,
    [
      id,
      task.project_id,
      pkg.title,
      `${pkg.title}\n\nRisk this package removes: ${pkg.risk}${repo}\n\nSplit from "${String(task.title)}" (${String(task.id)}) after discovery.`,
      Number(order?.n ?? 1),
    ],
  );
  return id;
}

registerWorkflowHandler({
  agent: PLANNING,
  capability: "planning",
  event: "work.state_changed",
  handle: async (ctx) => {
    if (typeof ctx.payload.taskId !== "string") return null;
    if (ctx.payload.verdict === "blocked") {
      return requestForTicket(ctx.db, ctx.projectId, ctx.payload.taskId, requestsOf(ctx.payload.blockers));
    }
    if (ctx.payload.verdict !== "split") return null;
    const packages = packagesOf(ctx.payload.children ?? ctx.payload.packages);
    if (packages.length < 2) return null;
    return decideDiscovery(ctx.db, { taskId: ctx.payload.taskId, decision: "split", packages }, "Project lead", (task, pkg) =>
      createPackage(ctx.db, task, pkg),
    );
  },
});
