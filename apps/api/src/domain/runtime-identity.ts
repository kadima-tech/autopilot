/*
 * Per-device runtime identity and approval.
 *
 * The shared worker token proves a machine knows the enrollment secret; it
 * never proves the operator trusts this machine. A runtime also presents an
 * X25519 public key and the contract's fingerprint, and only a runtime whose
 * key is approved is eligible for leases.
 *
 * The state machine itself lives in `@autopilot/contracts`; this module is the
 * database/HTTP side: record a hello, keep the row, and expose the operator's
 * approve/reject/remove decisions.
 */

import { randomUUID } from "node:crypto";
import {
  canRuntimeReceiveLeases,
  normalizeRuntimePublicKey,
  parseRuntimeApprovalState,
  runtimeFingerprint,
  runtimeIdentityAfterHello,
  type RuntimeApprovalState,
  type RuntimeIdentityOutcome,
  type RuntimeIdentityRecord,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { recordAudit, SETTINGS_ACTOR } from "./settings-audit";

type Row = Record<string, any>;

/** The identity columns as the contract's transition reads them. */
export function runtimeIdentityFromRow(row: Row | null | undefined): RuntimeIdentityRecord | null {
  if (!row) return null;
  return {
    publicKey: typeof row.public_key === "string" ? row.public_key : null,
    fingerprint: typeof row.fingerprint === "string" ? row.fingerprint : null,
    approvalState: parseRuntimeApprovalState(row.approval_state) ?? "pending",
    legacyUnclaimed: row.legacy_unclaimed === true,
  };
}

/** The approval fields every `RuntimeView` carries. */
export function runtimeApprovalFields(row: Row): {
  fingerprint: string | null;
  approvalState: RuntimeApprovalState;
  approvedBy: string | null;
  approvedAt: string | null;
  keyChangedAt: string | null;
  rejectedAt: string | null;
  removedAt: string | null;
} {
  return {
    fingerprint: typeof row.fingerprint === "string" ? row.fingerprint : null,
    approvalState: parseRuntimeApprovalState(row.approval_state) ?? "pending",
    approvedBy: typeof row.approved_by === "string" ? row.approved_by : null,
    approvedAt: row.approved_at ? new Date(row.approved_at).toISOString() : null,
    keyChangedAt: row.key_changed_at ? new Date(row.key_changed_at).toISOString() : null,
    rejectedAt: row.rejected_at ? new Date(row.rejected_at).toISOString() : null,
    removedAt: row.removed_at ? new Date(row.removed_at).toISOString() : null,
  };
}

export interface RuntimeHelloIdentity {
  publicKey?: unknown;
  fingerprint?: unknown;
}

export interface RuntimeHelloDetails extends RuntimeHelloIdentity {
  runtimeId: string;
  name: string;
  host: string;
  os: string;
  arch: string;
}

export interface RuntimeIdentityClaim {
  ok: true;
  outcome: RuntimeIdentityOutcome | "legacy";
  state: RuntimeApprovalState;
  fingerprint: string | null;
  keyChanged: boolean;
  /** Only an approved key may be admitted to lease dispatch. */
  approved: boolean;
  /** One line for the API log; includes why a pending/rejected runtime is not leased. */
  log: string | null;
}

export type RuntimeIdentityResult = RuntimeIdentityClaim | { ok: false; reason: string };

/**
 * Record one hello's identity and decide whether the socket may take leases.
 *
 * Unknown ids are inserted pending. A known id with a new key returns to
 * pending and never inherits the previous approval. A runtime row created
 * before per-device keys is grandfathered exactly once, onto its first key.
 */
export async function claimRuntimeIdentity(
  db: Db,
  runtime: Row | null,
  hello: RuntimeHelloDetails,
): Promise<RuntimeIdentityResult> {
  // An existing worker that has not upgraded yet still knows only the shared
  // token. It is already known and already approved, so it keeps working
  // until its first key arrives for the one-time grandfathering.
  if (!hello.publicKey && runtime && runtime.legacy_unclaimed === true && !runtime.public_key) {
    return {
      ok: true,
      outcome: "legacy",
      state: "approved",
      fingerprint: null,
      keyChanged: false,
      approved: true,
      log: `[api] runtime ${hello.runtimeId} has not presented a key yet; keeping its one-time legacy approval until the worker upgrades`,
    };
  }

  const publicKey = normalizeRuntimePublicKey(hello.publicKey);
  if (!publicKey) {
    return {
      ok: false,
      reason: `runtime ${hello.runtimeId} must present a valid X25519 public key; the shared worker token alone cannot enroll it`,
    };
  }
  const fingerprint = runtimeFingerprint(publicKey);
  if (!fingerprint) {
    return { ok: false, reason: `runtime ${hello.runtimeId} presented a public key that cannot be fingerprinted` };
  }
  if (typeof hello.fingerprint !== "string" || hello.fingerprint.trim() !== fingerprint) {
    return {
      ok: false,
      reason: `runtime ${hello.runtimeId} presented a fingerprint that does not match its public key`,
    };
  }

  const transition = runtimeIdentityAfterHello(runtimeIdentityFromRow(runtime), { publicKey, fingerprint });
  if (transition.outcome === "invalid") {
    return { ok: false, reason: `runtime ${hello.runtimeId}: ${transition.reason}` };
  }
  if (transition.outcome === "rejected") {
    return { ok: false, reason: `runtime ${hello.runtimeId} was rejected in the app; its key is refused` };
  }

  const approved = canRuntimeReceiveLeases(transition.state);
  if (!runtime) {
    await db.rows(
      `insert into runtimes
         (id, name, host, os, arch, capabilities, status, token, public_key, fingerprint,
          approval_state, legacy_unclaimed)
       values ($1,$2,$3,$4,$5,'{}'::jsonb,'offline',$6,$7,$8,$9,false)`,
      [
        hello.runtimeId,
        hello.name,
        hello.host,
        hello.os,
        hello.arch,
        randomUUID(),
        publicKey,
        fingerprint,
        transition.state,
      ],
    );
  } else if (transition.outcome === "grandfathered") {
    await db.rows(
      `update runtimes set public_key=$2, fingerprint=$3, approval_state='approved',
         legacy_unclaimed=false, approved_by='grandfathered', approved_at=now(),
         rejected_at=null, removed_at=null, key_changed_at=null
       where id=$1`,
      [hello.runtimeId, publicKey, fingerprint],
    );
  } else if (transition.outcome === "key-changed") {
    await db.rows(
      `update runtimes set public_key=$2, fingerprint=$3, approval_state='pending',
         legacy_unclaimed=false, approved_by=null, approved_at=null,
         key_changed_at=now(), rejected_at=null, removed_at=null
       where id=$1`,
      [hello.runtimeId, publicKey, fingerprint],
    );
  } else if (transition.outcome === "approved") {
    // The same approved key came back (a reconnect or a periodic re-register).
    await db.rows(
      `update runtimes set public_key=$2, fingerprint=$3, approval_state='approved', legacy_unclaimed=false
       where id=$1`,
      [hello.runtimeId, publicKey, fingerprint],
    );
  } else {
    // Newly enrolled, still pending, or returning after removal.
    await db.rows(
      `update runtimes set public_key=$2, fingerprint=$3, approval_state='pending', legacy_unclaimed=false
       where id=$1`,
      [hello.runtimeId, publicKey, fingerprint],
    );
  }

  const log =
    transition.outcome === "approved"
      ? null
      : `[api] runtime ${hello.runtimeId}: ${transition.reason}${approved ? "" : " — no leases until a user approves it"}`;
  return {
    ok: true,
    outcome: transition.outcome,
    state: transition.state,
    fingerprint,
    keyChanged: transition.keyChanged,
    approved,
    log,
  };
}

/** Record the operator's approval; returns false when the runtime is unknown. */
export async function approveRuntime(
  db: Db,
  runtimeId: string,
  actorId = SETTINGS_ACTOR,
): Promise<boolean> {
  const row = await db.one<Row>(`select id, name, fingerprint from runtimes where id = $1`, [runtimeId]);
  if (!row) return false;
  await db.tx(async (inner) => {
    await inner.rows(
      `update runtimes set approval_state='approved', approved_by=$2, approved_at=now(),
         rejected_at=null, removed_at=null, key_changed_at=null, legacy_unclaimed=false
       where id=$1`,
      [runtimeId, actorId],
    );
    await recordAudit(inner, {
      action: "runtime.approve",
      subjectKind: "runtime",
      subjectId: runtimeId,
      subjectLabel: typeof row.name === "string" ? row.name : runtimeId,
      actorId,
      detail: { fingerprint: row.fingerprint ?? null },
    });
  });
  return true;
}

/**
 * Refuse this runtime's key and record who did it.
 *
 * A rejected key is no longer trusted with the vault, so its wrapped copy is
 * deleted at the same time. Re-approving it later requires a fresh wrap.
 */
export async function rejectRuntime(
  db: Db,
  runtimeId: string,
  actorId = SETTINGS_ACTOR,
): Promise<boolean> {
  const row = await db.one<Row>(`select id, name, fingerprint from runtimes where id = $1`, [runtimeId]);
  if (!row) return false;
  await db.tx(async (inner) => {
    await inner.rows(
      `update runtimes set approval_state='rejected', approved_by=null, approved_at=null,
         rejected_at=now(), legacy_unclaimed=false
       where id=$1`,
      [runtimeId],
    );
    await inner.rows(
      `delete from credential_vault_recipients where recipient_kind='runtime' and recipient_id=$1`,
      [runtimeId],
    );
    await recordAudit(inner, {
      action: "runtime.reject",
      subjectKind: "runtime",
      subjectId: runtimeId,
      subjectLabel: typeof row.name === "string" ? row.name : runtimeId,
      actorId,
      detail: { fingerprint: row.fingerprint ?? null },
    });
  });
  return true;
}

/**
 * Revoke an approved runtime.
 *
 * The operator's remove action is the device revocation: the row leaves the
 * approved set so the scheduler stops issuing leases, the live socket is
 * disconnected by the route, and the wrapped vault key is deleted so the device
 * cannot open anything stored or rotated after this point.
 */
export async function removeRuntime(
  db: Db,
  runtimeId: string,
  actorId = SETTINGS_ACTOR,
): Promise<boolean> {
  const row = await db.one<Row>(`select id, name, fingerprint from runtimes where id = $1`, [runtimeId]);
  if (!row) return false;
  await db.tx(async (inner) => {
    await inner.rows(
      `update runtimes set approval_state='removed', approved_by=null, approved_at=null,
         removed_at=now(), legacy_unclaimed=false
       where id=$1`,
      [runtimeId],
    );
    await inner.rows(
      `delete from credential_vault_recipients where recipient_kind='runtime' and recipient_id=$1`,
      [runtimeId],
    );
    await recordAudit(inner, {
      action: "runtime.revoke",
      subjectKind: "runtime",
      subjectId: runtimeId,
      subjectLabel: typeof row.name === "string" ? row.name : runtimeId,
      actorId,
      detail: { fingerprint: row.fingerprint ?? null },
    });
  });
  return true;
}

/**
 * Set how many agents a computer runs at once; null returns it to its
 * worker's own setting or the default. False when the computer is unknown.
 */
export async function setRuntimeLimit(db: Db, runtimeId: string, maxConcurrent: number | null): Promise<boolean> {
  const row = await db.one<Row>(`update runtimes set max_concurrent = $2 where id = $1 returning id`, [runtimeId, maxConcurrent]);
  return Boolean(row);
}
