/*
 * The credential vault's audit ledger.
 *
 * Every approval, revocation and rotation is attributable: the actor is the
 * local operator today (the API has no user accounts), and the timestamp comes
 * from the database. The ledger is append-only from the app's point of view;
 * rows are never updated or deleted, so a revoked device's history survives the
 * runtime row it was about.
 */

import type { VaultAuditEntry } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

export const SETTINGS_ACTOR = "local-user";

export type AuditSubjectKind = "runtime" | "device" | "credential" | "vault" | "broker" | "investigation_target" | "investigation_rule" | "project";

export interface AuditInput {
  action: string;
  subjectKind: AuditSubjectKind;
  subjectId: string;
  subjectLabel?: string;
  actorId?: string;
  detail?: Record<string, unknown>;
}

/** Append one audit row. Never throws away the caller's write because of it. */
export async function recordAudit(db: Db, input: AuditInput): Promise<void> {
  await db.rows(
    `insert into settings_audit
       (id, action, subject_kind, subject_id, subject_label, actor_id, detail)
     values ($1,$2,$3,$4,$5,$6,$7::jsonb)`,
    [
      newId("audit"),
      input.action,
      input.subjectKind,
      input.subjectId,
      (input.subjectLabel ?? "").slice(0, 200),
      input.actorId ?? SETTINGS_ACTOR,
      JSON.stringify(input.detail ?? {}),
    ],
  );
}

/** The newest entries, bounded so the screen never asks for the whole ledger. */
export async function listAudit(db: Db, limit = 100): Promise<VaultAuditEntry[]> {
  const bounded = Math.min(200, Math.max(1, Math.trunc(limit)));
  const rows = await db.rows<Row>(
    `select * from settings_audit order by created_at desc, id desc limit $1`,
    [bounded],
  );
  return rows.map((row) => ({
    id: String(row.id),
    action: String(row.action),
    subjectKind: row.subject_kind as VaultAuditEntry["subjectKind"],
    subjectId: String(row.subject_id),
    subjectLabel: typeof row.subject_label === "string" ? row.subject_label : "",
    actorId: String(row.actor_id),
    detail: typeof row.detail === "string" ? JSON.parse(row.detail) : (row.detail ?? {}),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
  }));
}
