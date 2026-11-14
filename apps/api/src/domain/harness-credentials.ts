/*
 * Credential vault storage.
 *
 * The control plane is a courier and a shelf, never a key holder. The native
 * app creates the vault key, encrypts every credential, and seals one copy of
 * the vault key to each approved runtime. This module validates those
 * envelopes, records which approved keys they were sealed to, and stores the
 * ciphertext against a harness profile.
 *
 * Nothing here accepts, derives, logs or returns a plaintext credential or a
 * vault key. The recovery wrap is ciphertext too; only the user's recovery key
 * opens it.
 */

import {
  credentialSpecForKind,
  isCredentialCiphertext,
  isRecoveryWrap,
  isSealedBoxEnvelope,
  type HarnessCredentialKind,
  type HarnessCredentialSummary,
  type RecoveryWrap,
  type VaultRecipient,
  type VaultView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

/** Credential scope is the install today; #250 can add a profile dimension. */
export const INSTALL_VAULT_ID = "vault_install";

export type CredentialResult<T> = ({ ok: true } & T) | { ok: false; error: string };

function validRecipient(value: unknown): value is VaultRecipient {
  if (!value || typeof value !== "object") return false;
  const recipient = value as Partial<VaultRecipient>;
  if (recipient.kind !== "runtime" && recipient.kind !== "device") return false;
  if (typeof recipient.id !== "string" || !recipient.id.trim() || recipient.id.length > 200) return false;
  if (recipient.fingerprint !== null && recipient.fingerprint !== undefined && typeof recipient.fingerprint !== "string") {
    return false;
  }
  return isSealedBoxEnvelope(recipient.envelope);
}

interface VaultRow {
  id: string;
  recovery_wrap: unknown;
  created_at: unknown;
  updated_at: unknown;
}

function mapVault(row: VaultRow, recipients: Row[]): VaultView {
  return {
    id: String(row.id),
    recoveryWrap: row.recovery_wrap as RecoveryWrap,
    recipients: recipients.map((recipient) => ({
      kind: recipient.recipient_kind === "device" ? "device" : "runtime",
      id: String(recipient.recipient_id),
      fingerprint:
        typeof recipient.recipient_fingerprint === "string" ? recipient.recipient_fingerprint : null,
    })),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
  };
}

/** The vault as the native app reads it for display and recovery. */
export async function getVault(db: Db): Promise<VaultView | null> {
  const row = await db.one<VaultRow>(`select * from credential_vaults where id = $1`, [INSTALL_VAULT_ID]);
  if (!row) return null;
  const recipients = await db.rows<Row>(
    `select * from credential_vault_recipients where vault_id = $1 order by recipient_kind, recipient_id`,
    [INSTALL_VAULT_ID],
  );
  return mapVault(row, recipients);
}

/**
 * Check every recipient before writing anything.
 *
 * A runtime copy is only acceptable when the row is approved, has a key, and
 * the sealed fingerprint matches it. A changed key means a new device, so the
 * old approval must not carry a vault copy with it.
 */
async function validateRecipients(
  db: Db,
  recipients: unknown,
): Promise<{ ok: true; recipients: VaultRecipient[] } | { ok: false; error: string }> {
  if (!Array.isArray(recipients)) return { ok: false, error: "wrapped copies must be a list" };
  const seen = new Set<string>();
  const checked: VaultRecipient[] = [];
  for (const candidate of recipients) {
    if (!validRecipient(candidate)) {
      return { ok: false, error: "a wrapped vault key is malformed" };
    }
    const id = candidate.id.trim();
    const key = `${candidate.kind}:${id}`;
    if (seen.has(key)) return { ok: false, error: `duplicate wrapped copy for ${key}` };
    seen.add(key);

    if (candidate.kind === "runtime") {
      const runtime = await db.one<Row>(
        `select id, public_key, fingerprint, approval_state from runtimes where id = $1`,
        [id],
      );
      if (!runtime) return { ok: false, error: `unknown runtime ${id}` };
      if (runtime.approval_state !== "approved" || !runtime.public_key) {
        return { ok: false, error: `runtime ${id} is not an approved runtime with a key` };
      }
      if (!candidate.fingerprint) {
        return { ok: false, error: `the wrapped copy for runtime ${id} must name its fingerprint` };
      }
      if (runtime.fingerprint !== candidate.fingerprint) {
        return {
          ok: false,
          error: `the wrapped copy for runtime ${id} does not match its approved fingerprint`,
        };
      }
    } else if (!candidate.fingerprint) {
      // Device trust is #264; until then a device copy must still say which
      // public key it was sealed to, so a later mismatch is visible.
      return { ok: false, error: `the wrapped copy for device ${id} must name its fingerprint` };
    }

    checked.push({ ...candidate, id, fingerprint: candidate.fingerprint ?? null });
  }
  return { ok: true, recipients: checked };
}

async function replaceRecipients(db: Db, recipients: VaultRecipient[]): Promise<void> {
  await db.rows(`delete from credential_vault_recipients where vault_id = $1`, [INSTALL_VAULT_ID]);
  for (const recipient of recipients) {
    await db.rows(
      `insert into credential_vault_recipients
         (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope)
       values ($1,$2,$3,$4,$5::jsonb)`,
      [INSTALL_VAULT_ID, recipient.kind, recipient.id, recipient.fingerprint, JSON.stringify(recipient.envelope)],
    );
  }
}

/** Create or replace the vault and its wrapped copies. */
export async function saveVault(
  db: Db,
  input: { recoveryWrap: unknown; recipients?: unknown },
): Promise<CredentialResult<{ vault: VaultView }>> {
  if (!isRecoveryWrap(input.recoveryWrap)) {
    return { ok: false, error: "the recovery wrap must be the app's vault-key ciphertext" };
  }
  const checked = await validateRecipients(db, input.recipients ?? []);
  if (!checked.ok) return checked;

  await db.tx(async (inner) => {
    await inner.rows(
      `insert into credential_vaults (id, recovery_wrap)
       values ($1,$2::jsonb)
       on conflict (id) do update set recovery_wrap = excluded.recovery_wrap, updated_at = now()`,
      [INSTALL_VAULT_ID, JSON.stringify(input.recoveryWrap)],
    );
    await replaceRecipients(inner, checked.recipients);
  });

  const vault = await getVault(db);
  if (!vault) return { ok: false, error: "the vault could not be read after saving" };
  return { ok: true, vault };
}

/** Replace the wrapped copies after a recovery on a fresh device. */
export async function rewrapVault(
  db: Db,
  input: { recipients?: unknown },
): Promise<CredentialResult<{ vault: VaultView }>> {
  const existing = await getVault(db);
  if (!existing) return { ok: false, error: "No vault exists yet; enter the recovery key first" };
  const checked = await validateRecipients(db, input.recipients ?? []);
  if (!checked.ok) return checked;
  await db.tx(async (inner) => {
    await replaceRecipients(inner, checked.recipients);
    await inner.rows(`update credential_vaults set updated_at = now() where id = $1`, [INSTALL_VAULT_ID]);
  });
  const vault = await getVault(db);
  if (!vault) return { ok: false, error: "the vault could not be read after rewrapping" };
  return { ok: true, vault };
}

/**
 * The approved runtimes that must have a wrapped copy.
 *
 * Legacy approved rows without a public key are skipped: there is no key to
 * seal to until the worker upgrades and presents one.
 */
async function approvedRecipients(db: Db): Promise<Array<{ id: string; fingerprint: string }>> {
  const rows = await db.rows<Row>(
    `select id, fingerprint from runtimes
      where approval_state = 'approved' and public_key is not null`,
  );
  return rows.map((row) => ({ id: String(row.id), fingerprint: String(row.fingerprint ?? "") }));
}

/** Attach one encrypted credential to a harness profile. */
export async function saveCredential(
  db: Db,
  input: { profileId: unknown; kind: unknown; ciphertext: unknown },
): Promise<CredentialResult<{ credential: HarnessCredentialSummary }>> {
  const profileId = typeof input.profileId === "string" ? input.profileId.trim() : "";
  if (!profileId) return { ok: false, error: "A harness profile is required" };
  const spec = credentialSpecForKind(input.kind);
  if (!spec) return { ok: false, error: "Unknown headless credential kind" };
  if (!isCredentialCiphertext(input.ciphertext)) {
    return { ok: false, error: "The credential must be the native app's ciphertext envelope" };
  }

  const profile = await db.one<Row>(`select id, harness_id from harness_profiles where id = $1`, [profileId]);
  if (!profile) return { ok: false, error: "Unknown harness profile" };
  if (profile.harness_id !== spec.harnessId) {
    return {
      ok: false,
      error: `${spec.label} belongs to ${spec.harnessId}, not ${profile.harness_id}`,
    };
  }
  const vault = await getVault(db);
  if (!vault) {
    return { ok: false, error: "Create the vault in the native app before attaching a credential" };
  }

  // One wrapped copy per approved runtime. If an approved runtime is missing,
  // the credential would be undeliverable there, so refuse instead of storing
  // a half-usable secret.
  const approved = await approvedRecipients(db);
  const wrapped = new Set(vault.recipients.filter((r) => r.kind === "runtime").map((r) => r.id));
  const missing = approved.filter((runtime) => !wrapped.has(runtime.id));
  if (missing.length > 0) {
    return {
      ok: false,
      error: `The vault key is not wrapped for approved runtime${missing.length === 1 ? "" : "s"} ${missing
        .map((runtime) => runtime.id)
        .join(", ")}`,
    };
  }

  const id = newId("cred");
  await db.rows(
    `insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext)
     values ($1,$2,$3,$4,$5,$6::jsonb)
     on conflict (profile_id, kind) do update
       set ciphertext = excluded.ciphertext, vault_id = excluded.vault_id, updated_at = now()`,
    [id, profileId, spec.harnessId, spec.kind, INSTALL_VAULT_ID, JSON.stringify(input.ciphertext)],
  );
  const row = await db.one<Row>(
    `select created_at from harness_credentials where profile_id = $1 and kind = $2`,
    [profileId, spec.kind],
  );
  return {
    ok: true,
    credential: {
      kind: spec.kind as HarnessCredentialKind,
      envVar: spec.envVar,
      createdAt: toIso(row?.created_at) ?? new Date().toISOString(),
    },
  };
}

/** Credential metadata for the harness views, grouped by profile. */
export async function credentialSummaries(
  db: Db,
): Promise<Map<string, HarnessCredentialSummary[]>> {
  const rows = await db.rows<Row>(
    `select profile_id, kind, created_at from harness_credentials order by created_at asc`,
  );
  const byProfile = new Map<string, HarnessCredentialSummary[]>();
  for (const row of rows) {
    const spec = credentialSpecForKind(row.kind);
    if (!spec) continue;
    const list = byProfile.get(row.profile_id) ?? [];
    list.push({
      kind: spec.kind,
      envVar: spec.envVar,
      createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    });
    byProfile.set(row.profile_id, list);
  }
  return byProfile;
}
