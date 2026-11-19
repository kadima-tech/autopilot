/*
 * The install-wide read of environment access grants: every grant across
 * projects with the request waiting on the user and the writes approved
 * through it. Presentation only; approve and revoke call the existing
 * approval and revoke operations.
 */

import type { AccessInventoryEntry } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { mapGrant, type Row } from "./access-grant-store";

function scopeOf(row: Row): Record<string, any> {
  const value = typeof row.scope === "string" ? safeParse(row.scope) : row.scope;
  return value && typeof value === "object" ? value : {};
}

function safeParse(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

export async function listAccessInventory(db: Db): Promise<AccessInventoryEntry[]> {
  return inventory(db, null);
}

/** One project's environment grants as they stand now; the run snapshot filters this once. */
export async function projectAccessInventory(db: Db, projectId: string): Promise<AccessInventoryEntry[]> {
  return inventory(db, projectId);
}

async function inventory(db: Db, projectId: string | null): Promise<AccessInventoryEntry[]> {
  const grants = await db.rows<Row>(
    `select g.*, p.name as project_name from access_grants g
       left join projects p on p.id = g.project_id
      where $1::text is null or g.project_id = $1
      order by g.created_at desc, g.id asc`,
    [projectId],
  );
  const approvals = await db.rows<Row>(
    `select a.*, w.title as ticket_title from approvals a
       left join workstreams w on w.id = a.workstream_id
      where a.action in ('access_identity', 'access_write')
      order by a.requested_at desc, a.id desc`,
  );
  const byGrant = new Map<string, Row[]>();
  for (const approval of approvals) {
    const id = String(scopeOf(approval).grantId ?? "");
    if (id) byGrant.set(id, [...(byGrant.get(id) ?? []), approval]);
  }
  return grants.map((row) => {
    const grant = mapGrant(row);
    const mine = byGrant.get(grant.id) ?? [];
    const identity = mine.filter((approval) => approval.action === "access_identity");
    const pending = identity.find((approval) => approval.status === "pending");
    const latest = pending ?? identity[0];
    const explanation = latest ? String(scopeOf(latest).explanation ?? "").trim() : "";
    return {
      ...grant,
      projectName: typeof row.project_name === "string" ? row.project_name : grant.projectId,
      readScope: explanation || grant.kind,
      source: latest && typeof latest.ticket_title === "string" ? latest.ticket_title : null,
      pendingApprovalId: pending ? String(pending.id) : null,
      writes: mine
        .filter((approval) => approval.action === "access_write" && approval.status === "approved")
        .map((approval) => {
          const scope = scopeOf(approval);
          return {
            operation: String(scope.operation ?? ""),
            target: String(scope.target ?? ""),
            approvedBy: typeof approval.resolved_by === "string" ? approval.resolved_by : null,
            approvedAt: toIso(approval.resolved_at),
          };
        }),
    };
  });
}
