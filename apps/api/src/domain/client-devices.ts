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
 *
 * Registering a device and the operator's decisions are the Rust server's
 * (apps/server/src/domain/client_devices.rs); the vault settings read the list
 * here.
 */

import { parseRuntimeApprovalState, type VaultDeviceView } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";

type Row = Record<string, any>;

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
