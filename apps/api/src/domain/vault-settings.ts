/*
 * The Settings read for the credential vault.
 *
 * One query assembles what the screen shows: every stored credential (metadata
 * only), every device that can hold a wrapped key (runtimes and trusted client
 * devices), the vault's recipient list, and the audit ledger. Credential values
 * and ciphertext are deliberately absent; rotation reads them from its own
 * endpoint because re-encryption is the only operation that needs them.
 */

import type {
  VaultDeviceView,
  VaultRotationView,
  VaultSettingsView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { listClientDeviceViews } from "./client-devices";
import { getVault, listCredentialViews, listRotationCredentials } from "./harness-credentials";
import { listAudit } from "./settings-audit";
import { listRuntimeViews } from "./views";

/** A device that checked in within this window is shown as online. */
const DEVICE_ONLINE_MS = 5 * 60_000;

function deviceOnline(lastSeen: string | null, now = Date.now()): boolean {
  if (!lastSeen) return false;
  const at = Date.parse(lastSeen);
  return Number.isFinite(at) && now - at < DEVICE_ONLINE_MS;
}

function wrapped(
  kind: "runtime" | "device",
  id: string,
  fingerprint: string | null,
  vault: Awaited<ReturnType<typeof getVault>>,
): boolean {
  if (!fingerprint || !vault) return false;
  return vault.recipients.some(
    (recipient) =>
      recipient.kind === kind &&
      recipient.id === id &&
      recipient.fingerprint === fingerprint,
  );
}

export async function getVaultSettings(db: Db): Promise<VaultSettingsView> {
  const [vault, credentials, runtimes, clientDevices, audit] = await Promise.all([
    getVault(db),
    listCredentialViews(db),
    listRuntimeViews(db),
    listClientDeviceViews(db),
    listAudit(db),
  ]);

  const runtimeDevices: VaultDeviceView[] = runtimes.map((runtime) => ({
    kind: "runtime",
    id: runtime.id,
    name: runtime.name || runtime.id,
    host: runtime.host,
    os: runtime.os,
    arch: runtime.arch,
    publicKey: runtime.publicKey,
    fingerprint: runtime.fingerprint,
    approvalState: runtime.approvalState,
    approvedBy: runtime.approvedBy,
    approvedAt: runtime.approvedAt,
    removedAt: runtime.removedAt,
    online: runtime.status === "online",
    lastSeen: runtime.lastSeen,
    createdAt: runtime.createdAt,
    wrapped: wrapped("runtime", runtime.id, runtime.fingerprint, vault),
  }));

  const trustedDevices: VaultDeviceView[] = clientDevices.map((device) => ({
    ...device,
    online: deviceOnline(device.lastSeen),
    wrapped: wrapped("device", device.id, device.fingerprint, vault),
  }));

  return {
    vault,
    credentials,
    devices: [...runtimeDevices, ...trustedDevices],
    audit,
  };
}

/** The ciphertext read that the native app re-encrypts for a rotation. */
export async function getVaultRotation(db: Db): Promise<VaultRotationView> {
  const [credentials, vault] = await Promise.all([listRotationCredentials(db), getVault(db)]);
  return {
    credentials,
    recipients: (vault?.recipients ?? []).map((recipient) => ({
      kind: recipient.kind,
      id: recipient.id,
      fingerprint: recipient.fingerprint,
    })),
  };
}
