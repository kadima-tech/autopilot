/*
 * Storage for environment access grants: rows, views and vault rotation.
 *
 * No function here returns ciphertext except the rotation reader, which the
 * native app needs to re-encrypt under a new vault key (the same exception the
 * other vault entries make).
 */

import {
  ACCESS_GRANT_STATE_LABELS,
  isCredentialCiphertext,
  type AccessGrantState,
  type AccessGrantView,
  type AccessSetupMode,
  type AccessSetupStep,
  type CredentialCiphertext,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";

export type Row = Record<string, any>;

function parseSteps(value: unknown): AccessSetupStep[] {
  const raw = typeof value === "string" ? safeParse(value) : value;
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((item): AccessSetupStep[] => {
    if (!item || typeof item !== "object") return [];
    const step = item as Partial<AccessSetupStep>;
    if (typeof step.id !== "string" || typeof step.text !== "string") return [];
    return [
      {
        id: step.id,
        owner: typeof step.owner === "string" ? step.owner : "You",
        text: step.text,
        kind: step.kind === "credential" ? "credential" : "manual",
        done: step.done === true,
      },
    ];
  });
}

function safeParse(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

export function mapGrant(row: Row): AccessGrantView {
  const state = String(row.state) as AccessGrantState;
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    environment: String(row.environment),
    kind: String(row.kind),
    identity: String(row.identity),
    state,
    stateLabel: ACCESS_GRANT_STATE_LABELS[state] ?? state,
    setupMode: String(row.setup_mode) as AccessSetupMode,
    setup: parseSteps(row.setup),
    approvedBy: typeof row.approved_by === "string" ? row.approved_by : null,
    approvedAt: toIso(row.approved_at),
    lastUsedAt: toIso(row.last_used_at),
    revokedAt: toIso(row.revoked_at),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
  };
}

export async function loadGrantRow(db: Db, id: string): Promise<Row | null> {
  return (await db.one<Row>(`select * from access_grants where id = $1`, [id])) ?? null;
}

export async function listGrants(db: Db, projectId: string): Promise<AccessGrantView[]> {
  const rows = await db.rows<Row>(
    `select * from access_grants where project_id = $1 order by created_at asc, id asc`,
    [projectId],
  );
  return rows.map(mapGrant);
}

/** Ciphertexts the native app re-encrypts when the vault key rotates. Revoked grants hold none. */
export async function listAccessGrantRotationSecrets(
  db: Db,
): Promise<Array<{ id: string; ciphertext: CredentialCiphertext }>> {
  const rows = await db.rows<Row>(
    `select id, ciphertext from access_grants where ciphertext is not null order by id`,
  );
  return rows.flatMap((row) =>
    isCredentialCiphertext(row.ciphertext) ? [{ id: String(row.id), ciphertext: row.ciphertext }] : [],
  );
}

export async function applyAccessGrantRotation(
  db: Db,
  replacements: Array<{ id: string; ciphertext: CredentialCiphertext }>,
): Promise<void> {
  for (const replacement of replacements) {
    await db.rows(`update access_grants set ciphertext = $2::jsonb, updated_at = now() where id = $1`, [
      replacement.id,
      JSON.stringify(replacement.ciphertext),
    ]);
  }
}
