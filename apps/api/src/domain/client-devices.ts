/*
 * Trusted client devices.
 *
 * The native app is a client device, not a runtime: it never takes a lease.
 * It owns an X25519 key pair in the OS secure store and presents the public
 * half once. An approved client device is eligible for a sealed copy of the
 * vault key, exactly like an approved runtime; a pending or removed one gets
 * nothing.
 *
 * Only the public key and the contract fingerprint are stored. The private half
 * never leaves the app, and a changed key is a new device that must be approved
 * again.
 */

import {
  normalizeRuntimePublicKey,
  parseRuntimeApprovalState,
  runtimeFingerprint,
  type RuntimeApprovalState,
  type VaultDeviceView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { recordAudit, SETTINGS_ACTOR } from "./settings-audit";

type Row = Record<string, any>;

export interface RegisterClientDeviceInput {
  name?: unknown;
  host?: unknown;
  os?: unknown;
  arch?: unknown;
  machineId?: unknown;
  publicKey?: unknown;
  actorId?: string;
}

function text(value: unknown, max = 200): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed ? trimmed.slice(0, max) : null;
}

/** A stable id from the fingerprint, so re-registering the same key is idempotent. */
export function clientDeviceId(fingerprint: string): string {
  return `cdev_${fingerprint.replace(/^rtfp-/, "").replace(/-/g, "").toLowerCase()}`;
}

function view(row: Row): VaultDeviceView {
  return {
    kind: "device",
    id: String(row.id),
    name: typeof row.name === "string" && row.name ? row.name : String(row.id),
    host: typeof row.host === "string" ? row.host : null,
    os: typeof row.os === "string" ? row.os : null,
    arch: typeof row.arch === "string" ? row.arch : null,
    machineId: typeof row.machine_id === "string" && row.machine_id ? row.machine_id : null,
    publicKey: typeof row.public_key === "string" ? row.public_key : null,
    fingerprint: typeof row.fingerprint === "string" ? row.fingerprint : null,
    approvalState: parseRuntimeApprovalState(row.approval_state) ?? "pending",
    approvedBy: typeof row.approved_by === "string" ? row.approved_by : null,
    approvedAt: toIso(row.approved_at),
    removedAt: toIso(row.removed_at),
    online: false,
    lastSeen: toIso(row.last_seen),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    wrapped: false,
  };
}

export async function listClientDeviceViews(db: Db): Promise<VaultDeviceView[]> {
  const rows = await db.rows<Row>(`select * from client_devices order by created_at asc`);
  return rows.map(view);
}

/**
 * Record one native device. Re-registering the same key keeps its approval;
 * a removed device returns as pending, and a rejected key stays rejected.
 */
export async function registerClientDevice(
  db: Db,
  input: RegisterClientDeviceInput,
): Promise<{ ok: true; device: VaultDeviceView } | { ok: false; error: string }> {
  const publicKey = normalizeRuntimePublicKey(input.publicKey);
  if (!publicKey) return { ok: false, error: "The client device did not present a valid X25519 public key" };
  const fingerprint = runtimeFingerprint(publicKey);
  if (!fingerprint) return { ok: false, error: "The client device's key could not be fingerprinted" };

  const name = text(input.name, 120) || "This device";
  const host = text(input.host);
  const os = text(input.os, 80);
  const arch = text(input.arch, 80);
  const machineId = text(input.machineId, 80);
  const id = clientDeviceId(fingerprint);
  const existing = await db.one<Row>(`select * from client_devices where fingerprint = $1`, [fingerprint]);
  if (!existing) {
    await db.rows(
      `insert into client_devices
         (id, name, host, os, arch, machine_id, public_key, fingerprint, approval_state, last_seen)
       values ($1,$2,$3,$4,$5,$6,$7,$8,'pending',now())`,
      [id, name, host, os, arch, machineId, publicKey, fingerprint],
    );
  } else {
    // A removed device is a new request; a rejected one stays refused until the
    // operator changes that decision.
    const nextState: RuntimeApprovalState =
      existing.approval_state === "removed"
        ? "pending"
        : (parseRuntimeApprovalState(existing.approval_state) ?? "pending");
    await db.rows(
      `update client_devices
          set name=$2, host=$3, os=$4, arch=$5, last_seen=now(),
              approval_state=$6,
              approved_by=case when $6 = 'approved' then approved_by else null end,
              approved_at=case when $6 = 'approved' then approved_at else null end,
              removed_at=case when $6 = 'pending' then null else removed_at end,
              machine_id=coalesce($7, machine_id)
        where fingerprint=$1`,
      [fingerprint, name, host, os, arch, nextState, machineId],
    );
  }
  const saved = await db.one<Row>(`select * from client_devices where fingerprint = $1`, [fingerprint]);
  if (!saved) return { ok: false, error: "The client device could not be read after registering" };
  return { ok: true, device: view(saved) };
}

async function decide(
  db: Db,
  id: string,
  action: "approved" | "rejected" | "removed",
  actorId: string,
): Promise<boolean> {
  const row = await db.one<Row>(`select * from client_devices where id = $1`, [id]);
  if (!row) return false;
  const label = typeof row.name === "string" && row.name ? row.name : id;
  await db.tx(async (inner) => {
    if (action === "approved") {
      await inner.rows(
        `update client_devices set approval_state='approved', approved_by=$2, approved_at=now(),
           rejected_at=null, removed_at=null where id=$1`,
        [id, actorId],
      );
    } else {
      await inner.rows(
        `update client_devices set approval_state=$2,
           approved_by=null, approved_at=null,
           ${action === "rejected" ? "rejected_at=now(), removed_at=null" : "removed_at=now()"}
         where id=$1`,
        [id, action],
      );
      // Revoking or refusing a device immediately removes its wrapped copy.
      await inner.rows(
        `delete from credential_vault_recipients where recipient_kind='device' and recipient_id=$1`,
        [id],
      );
    }
    await recordAudit(inner, {
      action: `device.${action === "approved" ? "approve" : action === "rejected" ? "reject" : "revoke"}`,
      subjectKind: "device",
      subjectId: id,
      subjectLabel: label,
      actorId,
      detail: { fingerprint: row.fingerprint ?? null, os: row.os ?? null },
    });
  });
  return true;
}

export async function approveClientDevice(db: Db, id: string, actorId = SETTINGS_ACTOR): Promise<boolean> {
  return decide(db, id, "approved", actorId);
}

export async function rejectClientDevice(db: Db, id: string, actorId = SETTINGS_ACTOR): Promise<boolean> {
  return decide(db, id, "rejected", actorId);
}

export async function removeClientDevice(db: Db, id: string, actorId = SETTINGS_ACTOR): Promise<boolean> {
  return decide(db, id, "removed", actorId);
}
