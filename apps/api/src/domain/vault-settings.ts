/*
 * What rotating the credential vault's key reads: every value it must
 * re-encrypt, as ciphertext. The Settings read (credentials, devices,
 * computers, the audit ledger) is the Rust server's
 * (apps/server/src/domain/vault.rs).
 */

import type { VaultRotationView } from "@autopilot/contracts";
import { isCredentialCiphertext } from "@autopilot/contracts";
import type { Db } from "../db";
import { getVault, listRotationCredentials } from "./harness-credentials";
import { listAccessGrantRotationSecrets } from "./access-grant-store";
import { listRotationProjectFiles } from "./project-vault";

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
