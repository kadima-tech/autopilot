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
  DetectedHarness,
  RuntimeHarnessSummary,
  RuntimeView,
  VaultDeviceView,
  VaultRotationView,
  VaultSettingsView,
} from "@autopilot/contracts";
import { groupComputers, HARNESS_CATALOG, isCredentialCiphertext } from "@autopilot/contracts";
import type { Db } from "../db";
import { listClientDeviceViews } from "./client-devices";
import { getVault, listCredentialViews, listRotationCredentials } from "./harness-credentials";
import { listAccessGrantRotationSecrets } from "./access-grant-store";
import { listRotationProjectFiles } from "./project-vault";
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
    machineId: runtime.machineId,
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

  const devices = [...runtimeDevices, ...trustedDevices];
  return {
    vault,
    credentials,
    devices,
    computers: groupComputers(devices, runtimeHarnessSummaries(runtimes)),
    audit,
  };
}

/**
 * Per runtime: the harnesses it reported ready, by display name, and the
 * catalog harnesses it lacks that it can install from npm.
 */
function runtimeHarnessSummaries(runtimes: RuntimeView[]): Record<string, RuntimeHarnessSummary> {
  const out: Record<string, RuntimeHarnessSummary> = {};
  for (const runtime of runtimes) {
    const reported = Array.isArray(runtime.capabilities?.harnesses)
      ? (runtime.capabilities.harnesses as DetectedHarness[])
      : [];
    const ready = reported.filter(
      (harness) => harness?.installed && harness.status === "ready" && typeof harness.name === "string",
    );
    out[runtime.id] = {
      ready: ready.map((harness) => harness.name),
      // Only a runtime that reports harnesses at all can be asked to install one.
      installable: reported.length
        ? HARNESS_CATALOG.filter(
            (spec) => spec.npmPackage && !ready.some((harness) => harness.id === spec.id),
          ).map((spec) => ({ harnessId: spec.id, name: spec.name }))
        : [],
    };
  }
  return out;
}

/** The ciphertext read that the native app re-encrypts for a rotation. */
export async function getVaultRotation(db: Db): Promise<VaultRotationView> {
  const [credentials, vault] = await Promise.all([listRotationCredentials(db), getVault(db)]);
  return {
    credentials,
    brokerAccounts: await listBrokerRotationAccounts(db),
    accessGrants: await listAccessGrantRotationSecrets(db),
    projectFiles: await listRotationProjectFiles(db),
    recipients: (vault?.recipients ?? []).map((recipient) => ({
      kind: recipient.kind,
      id: recipient.id,
      fingerprint: recipient.fingerprint,
    })),
  };
}

/** Broker accounts the rotation must cover, without exposing token metadata. */
async function listBrokerRotationAccounts(
  db: Db,
): Promise<VaultRotationView["brokerAccounts"]> {
  const rows = await db.rows<Record<string, any>>(
    `select id, harness_id, display_name, ciphertext from broker_accounts
      where status <> 'revoked' and ciphertext is not null order by id`,
  );
  const out: VaultRotationView["brokerAccounts"] = [];
  for (const row of rows) {
    if (!isCredentialCiphertext(row.ciphertext)) continue;
    out.push({
      id: String(row.id),
      harnessId: String(row.harness_id),
      displayName: typeof row.display_name === "string" ? row.display_name : String(row.harness_id),
      ciphertext: row.ciphertext,
    });
  }
  return out;
}
