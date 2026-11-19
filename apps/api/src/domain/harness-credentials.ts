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
  HARNESS_CATALOG,
  credentialSpecForKind,
  isCredentialCiphertext,
  isRecoveryWrap,
  isSealedBoxEnvelope,
  type HarnessCredentialKind,
  type HarnessCredentialProbe,
  type HarnessCredentialSummary,
  type LeaseCredential,
  type RecoveryWrap,
  type RotatedCredential,
  type SealedBoxEnvelope,
  type VaultRecipient,
  type VaultRotationCredential,
  type VaultView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";
import { recordAudit } from "./settings-audit";
import { applyBrokerRotation, listBrokerRotationSecrets } from "./credential-broker";
import { applyAccessGrantRotation, listAccessGrantRotationSecrets } from "./access-grant-store";
import { INSTALL_VAULT_ID } from "./vault-constants";

export { INSTALL_VAULT_ID } from "./vault-constants";

type Row = Record<string, any>;

/** The catalogue name, for a Settings row; the id is the fallback. */
function harnessName(harnessId: string): string {
  return HARNESS_CATALOG.find((harness) => harness.id === harnessId)?.name ?? harnessId;
}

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
    } else {
      // A client device is trusted only while its row says so, and only for the
      // key it enrolled with. A changed key is a new device.
      const device = await db.one<Row>(
        `select id, public_key, fingerprint, approval_state from client_devices where id = $1`,
        [id],
      );
      if (!device) return { ok: false, error: `unknown client device ${id}` };
      if (device.approval_state !== "approved" || !device.public_key) {
        return { ok: false, error: `client device ${id} is not an approved device with a key` };
      }
      if (!candidate.fingerprint) {
        return { ok: false, error: `the wrapped copy for device ${id} must name its fingerprint` };
      }
      if (device.fingerprint !== candidate.fingerprint) {
        return {
          ok: false,
          error: `the wrapped copy for device ${id} does not match its approved fingerprint`,
        };
      }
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
async function approvedRecipients(
  db: Db,
): Promise<Array<{ kind: "runtime" | "device"; id: string; fingerprint: string }>> {
  const runtimes = await db.rows<Row>(
    `select id, fingerprint from runtimes
      where approval_state = 'approved' and public_key is not null`,
  );
  const devices = await db.rows<Row>(
    `select id, fingerprint from client_devices
      where approval_state = 'approved' and public_key is not null`,
  );
  return [
    ...runtimes.map((row) => ({
      kind: "runtime" as const,
      id: String(row.id),
      fingerprint: String(row.fingerprint ?? ""),
    })),
    ...devices.map((row) => ({
      kind: "device" as const,
      id: String(row.id),
      fingerprint: String(row.fingerprint ?? ""),
    })),
  ];
}

/**
 * Whether a new ciphertext may be stored: the vault exists and its key is
 * wrapped for every approved device. A missing wrap would make the secret
 * undeliverable there, so the write is refused instead.
 */
export async function vaultAcceptsSecrets(db: Db): Promise<CredentialResult<{ vault: VaultView }>> {
  const vault = await getVault(db);
  if (!vault) {
    return { ok: false, error: "Create the vault in the native app before attaching a credential" };
  }
  const approved = await approvedRecipients(db);
  const wrapped = new Set(vault.recipients.map((r) => `${r.kind}:${r.id}`));
  const missing = approved.filter((recipient) => !wrapped.has(`${recipient.kind}:${recipient.id}`));
  if (missing.length > 0) {
    return {
      ok: false,
      error: `The vault key is not wrapped for approved ${missing
        .map((recipient) => recipient.kind)
        .filter((kind, index, all) => all.indexOf(kind) === index)
        .join(" and ")} ${missing.map((recipient) => recipient.id).join(", ")}`,
    };
  }
  return { ok: true, vault };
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

  const profile = await db.one<Row>(`select id, harness_id, name from harness_profiles where id = $1`, [profileId]);
  if (!profile) return { ok: false, error: "Unknown harness profile" };
  if (profile.harness_id !== spec.harnessId) {
    return {
      ok: false,
      error: `${spec.label} belongs to ${spec.harnessId}, not ${profile.harness_id}`,
    };
  }
  const gate = await vaultAcceptsSecrets(db);
  if (!gate.ok) return gate;

  const existing = await db.one<Row>(
    `select id from harness_credentials where profile_id = $1 and kind = $2`,
    [profileId, spec.kind],
  );
  const id = existing?.id ? String(existing.id) : newId("cred");
  const action = existing ? "credential.rotate" : "credential.create";
  const label = `${spec.label} · ${profile.name ?? profileId}`;
  await db.tx(async (inner) => {
    await inner.rows(
      `insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext)
       values ($1,$2,$3,$4,$5,$6::jsonb)
       on conflict (profile_id, kind) do update
         set ciphertext = excluded.ciphertext, vault_id = excluded.vault_id, updated_at = now()`,
      [id, profileId, spec.harnessId, spec.kind, INSTALL_VAULT_ID, JSON.stringify(input.ciphertext)],
    );
    await inner.rows(`update harness_profiles set credential_rejected_at = null where id = $1`, [profileId]);
    await recordAudit(inner, {
      action,
      subjectKind: "credential",
      subjectId: id,
      subjectLabel: label,
      detail: { profileId, harnessId: spec.harnessId, kind: spec.kind },
    });
  });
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

/** Every stored credential with the metadata Settings shows. Never ciphertext. */
export async function listCredentialViews(db: Db): Promise<
  import("@autopilot/contracts").HarnessCredentialView[]
> {
  const rows = await db.rows<Row>(
    `select hc.id, hc.profile_id, hp.name as profile_name, hc.harness_id, hc.kind,
            hc.created_at, hc.updated_at, hc.last_used_at
       from harness_credentials hc
       join harness_profiles hp on hp.id = hc.profile_id
      order by hc.harness_id, hc.kind, hp.name`,
  );
  const views = new Map<string, import("@autopilot/contracts").HarnessCredentialView>();
  for (const row of rows) {
    const spec = credentialSpecForKind(row.kind);
    if (!spec) continue;
    const id = String(row.id);
    const profile = {
      id: String(row.profile_id),
      name: typeof row.profile_name === "string" && row.profile_name ? row.profile_name : String(row.profile_id),
    };
    // One row per profile+kind today (#250 may add a profile dimension), so a
    // credential id normally has exactly one profile. Grouping by id keeps the
    // wire shape correct if a future row is shared.
    const existing = views.get(id);
    if (existing) {
      if (!existing.profiles.some((ref) => ref.id === profile.id)) existing.profiles.push(profile);
      continue;
    }
    views.set(id, {
      id,
      kind: spec.kind,
      envVar: spec.envVar,
      label: spec.label,
      harnessId: spec.harnessId,
      harnessName: harnessName(spec.harnessId),
      profiles: [profile],
      createdAt: toIso(row.created_at) ?? new Date().toISOString(),
      updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
      lastUsedAt: toIso(row.last_used_at),
    });
  }
  return [...views.values()];
}

/** Ciphertext only, for the one client action that re-encrypts the vault. */
export async function listRotationCredentials(db: Db): Promise<VaultRotationCredential[]> {
  const rows = await db.rows<Row>(
    `select hc.id, hc.profile_id, hp.name as profile_name, hc.harness_id, hc.kind, hc.ciphertext
       from harness_credentials hc
       join harness_profiles hp on hp.id = hc.profile_id
      order by hc.harness_id, hc.kind, hp.name`,
  );
  const out: VaultRotationCredential[] = [];
  for (const row of rows) {
    const spec = credentialSpecForKind(row.kind);
    if (!spec || !isCredentialCiphertext(row.ciphertext)) continue;
    out.push({
      id: String(row.id),
      profileId: String(row.profile_id),
      profileName: typeof row.profile_name === "string" ? row.profile_name : String(row.profile_id),
      harnessId: spec.harnessId,
      harnessName: harnessName(spec.harnessId),
      kind: spec.kind,
      ciphertext: row.ciphertext,
    });
  }
  return out;
}

/**
 * One kind of rotated ciphertext, checked against the rows it must replace:
 * every stored id exactly once, nothing unknown, each a valid envelope.
 */
function rotationReplacements(
  expectedIds: string[],
  candidates: unknown,
  noun: { one: string; many: string },
): { ok: true; replacements: Map<string, RotatedCredential> } | { ok: false; error: string } {
  const expected = new Set(expectedIds);
  const replacements = new Map<string, RotatedCredential>();
  for (const candidate of Array.isArray(candidates) ? candidates : []) {
    if (!candidate || typeof candidate !== "object") {
      return { ok: false, error: `a rotated ${noun.one} is malformed` };
    }
    const row = candidate as Partial<RotatedCredential>;
    if (typeof row.id !== "string" || !row.id.trim()) {
      return { ok: false, error: `a rotated ${noun.one} has no id` };
    }
    const id = row.id.trim();
    if (replacements.has(id)) return { ok: false, error: `duplicate rotated ${noun.one} ${id}` };
    if (!expected.has(id)) return { ok: false, error: `unknown ${noun.one} ${id}` };
    if (!isCredentialCiphertext(row.ciphertext)) {
      return { ok: false, error: `rotated ${noun.one} ${id} is not a valid ciphertext envelope` };
    }
    replacements.set(id, { id, ciphertext: row.ciphertext });
  }
  const missing = expectedIds.filter((id) => !replacements.has(id));
  if (missing.length > 0) {
    return {
      ok: false,
      error: `the vault rotation is missing ${missing.length === 1 ? noun.one : noun.many} ${missing.join(", ")}`,
    };
  }
  return { ok: true, replacements };
}

/**
 * Re-encrypt every credential and re-wrap the vault key in one transaction.
 *
 * The native app has already done the cryptography: it opened every credential
 * under the old key, generated a new one, re-encrypted each value and sealed
 * the new key to every remaining approved device. Here we only validate that
 * the replacement set covers exactly the stored rows, then swap all of it at
 * once. A partial rotation would leave rows under a key the new wrap does not
 * open, so any mismatch refuses the whole write.
 */
export async function rotateVault(
  db: Db,
  input: {
    recoveryWrap: unknown;
    recipients: unknown;
    credentials: unknown;
    brokerAccounts?: unknown;
    projectFiles?: unknown;
    accessGrants?: unknown;
  },
): Promise<CredentialResult<{ vault: VaultView }>> {
  if (!isRecoveryWrap(input.recoveryWrap)) {
    return { ok: false, error: "the recovery wrap must be the app's new vault-key ciphertext" };
  }
  const checked = await validateRecipients(db, input.recipients ?? []);
  if (!checked.ok) return checked;
  if (!Array.isArray(input.credentials)) {
    return { ok: false, error: "the rotated credentials must be a list" };
  }

  const stored = await db.rows<Row>(`select id from harness_credentials order by id`);
  const credentials = rotationReplacements(
    stored.map((row) => String(row.id)),
    input.credentials,
    { one: "credential", many: "credentials" },
  );
  if (!credentials.ok) return credentials;
  const replacements = credentials.replacements;

  // Broker refresh tokens and project vault files live under the same vault
  // key. A rotation that skipped one would leave it unreadable, so each
  // replacement set must cover its stored rows exactly.
  const brokerSecrets = await listBrokerRotationSecrets(db);
  if (!Array.isArray(input.brokerAccounts) && brokerSecrets.length > 0) {
    return {
      ok: false,
      error: "the vault rotation is missing the subscription account credentials",
    };
  }
  const broker = rotationReplacements(
    brokerSecrets.map((secret) => secret.id),
    input.brokerAccounts ?? [],
    { one: "subscription account", many: "subscription accounts" },
  );
  if (!broker.ok) return broker;
  const brokerReplacements = broker.replacements;

  const storedFiles = await db.rows<Row>(`select id from project_vault_files order by id`);
  if (!Array.isArray(input.projectFiles) && storedFiles.length > 0) {
    return { ok: false, error: "the vault rotation is missing the project vault files" };
  }
  const files = rotationReplacements(
    storedFiles.map((row) => String(row.id)),
    input.projectFiles ?? [],
    { one: "project vault file", many: "project vault files" },
  );
  if (!files.ok) return files;

  // Environment access credentials live under the same vault key. Like the
  // broker's, the replacement set must cover every stored one exactly.
  const grantSecrets = await listAccessGrantRotationSecrets(db);
  const grantExpected = new Set(grantSecrets.map((secret) => secret.id));
  if (!Array.isArray(input.accessGrants) && grantExpected.size > 0) {
    return { ok: false, error: "the vault rotation is missing the environment access credentials" };
  }
  const grantReplacements = new Map<string, RotatedCredential>();
  for (const candidate of Array.isArray(input.accessGrants) ? input.accessGrants : []) {
    const row = (candidate && typeof candidate === "object" ? candidate : {}) as Partial<RotatedCredential>;
    const id = typeof row.id === "string" ? row.id.trim() : "";
    if (!id) return { ok: false, error: "a rotated environment access credential has no id" };
    if (grantReplacements.has(id)) return { ok: false, error: `duplicate rotated environment access credential ${id}` };
    if (!grantExpected.has(id)) return { ok: false, error: `unknown environment access credential ${id}` };
    if (!isCredentialCiphertext(row.ciphertext)) {
      return { ok: false, error: `rotated environment access credential ${id} is not a valid ciphertext envelope` };
    }
    grantReplacements.set(id, { id, ciphertext: row.ciphertext });
  }
  const missingGrants = [...grantExpected].filter((id) => !grantReplacements.has(id));
  if (missingGrants.length > 0) {
    return {
      ok: false,
      error: `the vault rotation is missing environment access credential${missingGrants.length === 1 ? "" : "s"} ${missingGrants.join(", ")}`,
    };
  }

  await db.tx(async (inner) => {
    await inner.rows(
      `insert into credential_vaults (id, recovery_wrap)
       values ($1,$2::jsonb)
       on conflict (id) do update set recovery_wrap = excluded.recovery_wrap, updated_at = now()`,
      [INSTALL_VAULT_ID, JSON.stringify(input.recoveryWrap)],
    );
    await replaceRecipients(inner, checked.recipients);
    for (const replacement of replacements.values()) {
      await inner.rows(
        `update harness_credentials set ciphertext = $2::jsonb, updated_at = now() where id = $1`,
        [replacement.id, JSON.stringify(replacement.ciphertext)],
      );
    }
    await applyBrokerRotation(inner, [...brokerReplacements.values()]);
    await applyAccessGrantRotation(inner, [...grantReplacements.values()]);
    for (const replacement of files.replacements.values()) {
      await inner.rows(
        `update project_vault_files set ciphertext = $2::jsonb, updated_at = now() where id = $1`,
        [replacement.id, JSON.stringify(replacement.ciphertext)],
      );
    }
    await recordAudit(inner, {
      action: "vault.rotate",
      subjectKind: "vault",
      subjectId: INSTALL_VAULT_ID,
      subjectLabel: "Credential vault",
      detail: {
        credentials: replacements.size,
        recipients: checked.recipients.length,
        brokerAccounts: brokerReplacements.size,
        projectFiles: files.replacements.size,
        accessGrants: grantReplacements.size,
      },
    });
  });

  const vault = await getVault(db);
  if (!vault) return { ok: false, error: "the vault could not be read after rotating" };
  return { ok: true, vault };
}

/* ------------------------------------------------------------------ */
/* Delivery to a runtime                                               */
/* ------------------------------------------------------------------ */

/**
 * The vault key sealed to this exact runtime key, or null.
 *
 * The fingerprint is compared as well as the id: a runtime that presented a
 * new key must not inherit the old key's wrap. Only an approved runtime with a
 * matching wrap can open a lease credential, so this is the delivery gate.
 */
export async function vaultEnvelopeForRuntime(
  db: Db,
  runtimeId: string,
  fingerprint: string | null,
): Promise<SealedBoxEnvelope | null> {
  if (!fingerprint) return null;
  const row = await db.one<Row>(
    `select envelope from credential_vault_recipients
      where vault_id = $1 and recipient_kind = 'runtime' and recipient_id = $2
        and recipient_fingerprint = $3
      limit 1`,
    [INSTALL_VAULT_ID, runtimeId, fingerprint],
  );
  return isSealedBoxEnvelope(row?.envelope) ? row.envelope : null;
}

/**
 * The credentials this approved runtime may probe after unwrapping the vault.
 *
 * Ciphertext only. A profile whose wrap is missing is deliberately excluded:
 * the runtime could not open it, and offering it a lease would fail later.
 */
export async function credentialProbesForRuntime(
  db: Db,
  runtimeId: string,
  fingerprint: string | null,
): Promise<HarnessCredentialProbe[]> {
  if (!fingerprint) return [];
  const rows = await db.rows<Row>(
    `select hc.profile_id, hc.harness_id, hc.kind, hc.ciphertext
       from harness_credentials hc
       join credential_vault_recipients r
         on r.vault_id = hc.vault_id
        and r.recipient_kind = 'runtime'
        and r.recipient_id = $1
        and r.recipient_fingerprint = $2
      order by hc.profile_id`,
    [runtimeId, fingerprint],
  );
  const probes: HarnessCredentialProbe[] = [];
  for (const row of rows) {
    const spec = credentialSpecForKind(row.kind);
    if (!spec || !isCredentialCiphertext(row.ciphertext)) continue;
    probes.push({
      profileId: String(row.profile_id),
      harnessId: String(row.harness_id),
      kind: spec.kind,
      envVar: spec.envVar,
      ciphertext: row.ciphertext,
    });
  }
  return probes;
}

/**
 * Whether this runtime may be sent ciphertext under `vaultId`: it is approved
 * and the vault key is wrapped for the key it presents now.
 */
export async function runtimeVaultAccess(
  db: Db,
  runtimeId: string,
  vaultId: string = INSTALL_VAULT_ID,
): Promise<{ ok: true } | { ok: false; error: string }> {
  const runtime = await db.one<Row>(
    `select id, approval_state, fingerprint from runtimes where id = $1`,
    [runtimeId],
  );
  if (!runtime || runtime.approval_state !== "approved" || !runtime.fingerprint) {
    return { ok: false, error: `runtime ${runtimeId} is not approved to receive credentials` };
  }
  const wrapped = await db.one<Row>(
    `select 1 as present from credential_vault_recipients
      where vault_id = $1 and recipient_kind = 'runtime' and recipient_id = $2
        and recipient_fingerprint = $3
      limit 1`,
    [vaultId, runtimeId, runtime.fingerprint],
  );
  if (!wrapped) {
    return {
      ok: false,
      error: `the vault key is not wrapped for runtime ${runtimeId}; approve it and rewrap the vault before it can run this credential`,
    };
  }
  return { ok: true };
}

/**
 * Resolve one profile's credential for a lease, or explain why it cannot be
 * delivered. A profile without a credential is a success with `null`.
 */
export async function leaseCredentialFor(
  db: Db,
  runtimeId: string,
  profileId: string | null,
): Promise<{ ok: true; credential: LeaseCredential | null } | { ok: false; error: string }> {
  if (!profileId) return { ok: true, credential: null };
  const row = await db.one<Row>(
    `select id, kind, vault_id, ciphertext from harness_credentials where profile_id = $1 order by created_at asc limit 1`,
    [profileId],
  );
  if (!row) return { ok: true, credential: null };
  const spec = credentialSpecForKind(row.kind);
  if (!spec) return { ok: false, error: `the credential attached to profile ${profileId} has an unknown kind` };
  if (!isCredentialCiphertext(row.ciphertext)) {
    return { ok: false, error: `the credential attached to profile ${profileId} is not a valid ciphertext envelope` };
  }
  const access = await runtimeVaultAccess(db, runtimeId, String(row.vault_id));
  if (!access.ok) return access;
  // The value is copied into the lease above, so a later rotation cannot change
  // an in-flight run. Record that this stored credential was actually used; a
  // timestamp is the only thing Settings adds, never the value.
  await db.rows(`update harness_credentials set last_used_at = now() where id = $1`, [row.id]);
  return {
    ok: true,
    credential: {
      profileId,
      kind: spec.kind,
      envVar: spec.envVar,
      ciphertext: row.ciphertext,
    },
  };
}

/**
 * The stable key for the unit an allowance belongs to.
 *
 * A profile is the credential the API stores, so every runtime that runs that
 * profile shares one key. The usage display and the scheduler use the same
 * value; keying either by runtime would let four workers over-commit one window.
 */
export function credentialKeyForProfile(profileId: string | null | undefined): string | null {
  return profileId ? `credential:${profileId}` : null;
}

/** Why a turn is waiting for a computer that can use its account, as the chat shows it. */
export function credentialUnavailableReason(detail: string): string {
  return `Waiting for a computer that can open this account's credential (${detail}).`;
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
