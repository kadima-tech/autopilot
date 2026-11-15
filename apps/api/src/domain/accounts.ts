import {
  harnessCredentialMethods,
  harnessDefinition,
  harnessShortName,
  type AccountView,
} from "@autopilot/contracts";
import type { Db } from "../db";

type Row = Record<string, any>;

/**
 * Every account across harnesses: each profile with the credential it runs
 * with, plus subscriptions connected before accounts were profiles.
 */
export async function listAccounts(db: Db): Promise<AccountView[]> {
  const [profiles, credentials, brokers] = await Promise.all([
    db.rows<Row>(`select id, harness_id, name, source_path from harness_profiles order by harness_id, name`),
    db.rows<Row>(`select profile_id, kind from harness_credentials`),
    db.rows<Row>(`select * from broker_accounts where status <> 'revoked' or revoked_at > now() - interval '7 days' order by created_at`),
  ]);
  const methods = harnessCredentialMethods();
  const brokerMethod = (harnessId: string) =>
    methods.find((method) => method.harnessId === harnessId && method.storage === "broker") ?? null;
  const harnessName = (harnessId: string) => harnessDefinition(harnessId)?.name ?? harnessId;

  const fromBroker = (row: Row, profileId: string | null, name: string): AccountView => {
    const status = row.revoked_at ? "revoked" : row.status === "needs_reconnect" ? "needs_reconnect" : "ready";
    const method = brokerMethod(String(row.harness_id));
    return {
      profileId,
      harnessId: String(row.harness_id),
      harnessName: harnessName(String(row.harness_id)),
      name,
      methodId: method?.id ?? null,
      methodLabel: method?.label ?? null,
      billing: "subscription",
      kind: "broker",
      status,
      detail:
        status === "needs_reconnect"
          ? `Sign in to ${harnessShortName(String(row.harness_id))} again to reconnect this account.`
          : status === "revoked"
            ? "Revoked; runs on it stop until you add it again."
            : null,
      plan: typeof row.plan_type === "string" ? row.plan_type : null,
      brokerAccountId: String(row.id),
      sourcePath: null,
    };
  };

  const out: AccountView[] = [];
  for (const profile of profiles) {
    const profileId = String(profile.id);
    const harnessId = String(profile.harness_id);
    const name = String(profile.name);
    const broker = brokers.find((row) => row.profile_id === profileId);
    if (broker) {
      out.push(fromBroker(broker, profileId, name));
      continue;
    }
    const kind = credentials.find((row) => row.profile_id === profileId)?.kind;
    const method = kind ? methods.find((entry) => entry.kind === kind) : null;
    const sourcePath = typeof profile.source_path === "string" && profile.source_path ? profile.source_path : null;
    out.push({
      profileId,
      harnessId,
      harnessName: harnessName(harnessId),
      name,
      methodId: method?.id ?? null,
      methodLabel: method?.label ?? null,
      billing: method?.billing ?? null,
      kind: method ? "vault" : "local",
      status: method || sourcePath ? "ready" : "no_credential",
      detail: method
        ? null
        : sourcePath
          ? `Uses the sign-in in ${sourcePath}, so it runs only on that computer.`
          : "No credential yet; add one so every computer can use it.",
      plan: null,
      brokerAccountId: null,
      sourcePath,
    });
  }
  // Subscriptions connected before accounts were profiles.
  for (const broker of brokers.filter((row) => !row.profile_id)) {
    out.push(fromBroker(broker, null, String(broker.display_name || harnessShortName(String(broker.harness_id)))));
  }
  return out;
}
