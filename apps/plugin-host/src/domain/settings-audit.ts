/*
 * The credential vault's audit ledger.
 *
 * Every approval, revocation and rotation is attributable: the actor is the
 * local operator today (the API has no user accounts), and the timestamp comes
 * from the database. The ledger is append-only from the app's point of view;
 * rows are never updated or deleted, so a revoked device's history survives the
 * runtime row it was about.
 */

import type { Db } from "../db";
import { newId } from "./ids";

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
