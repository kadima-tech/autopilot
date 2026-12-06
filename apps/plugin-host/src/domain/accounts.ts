import {
  harnessCredentialMethods,
  harnessDefinition,
  harnessShortName,
  isConfiguredAccount,
  type AccountState,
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
    db.rows<Row>(`select id, harness_id, name, source_path, credential_rejected_at from harness_profiles order by harness_id, name`),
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
        ? profile.credential_rejected_at
          ? `${harnessShortName(harnessId)} refused this credential. Rotate it; until then it is passed over when another account can run the turn.`
          : null
        : sourcePath
          ? `Imported from ${sourcePath} on one computer. It has no credential of its own, so nothing runs on it until you add one.`
          : "No credential yet, so nothing runs on it. Add one so every computer can use it.",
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

/** Each profile's account state, by profile id. */
export async function accountStates(db: Db): Promise<Map<string, AccountState>> {
  const states = new Map<string, AccountState>();
  for (const account of await listAccounts(db)) {
    if (account.profileId) states.set(account.profileId, { kind: account.kind, status: account.status });
  }
  return states;
}

/** The configured accounts of each harness, by harness id, in the order they are offered. */
export type HarnessAccounts = ReadonlyMap<string, readonly string[]>;

/** What a worker's failure starts with when the harness refused the credential the lease carried. */
const CREDENTIAL_REJECTED = /credential rejected:/i;

export const isCredentialRejection = (error: string | null | undefined) => CREDENTIAL_REJECTED.test(error ?? "");

/**
 * Remember how a turn's account fared: a refused credential marks the account,
 * and a turn that completes on it clears the mark, as rotating the credential does.
 */
export async function noteCredentialOutcome(db: Db, profileId: unknown, status: string, error: string | null | undefined): Promise<void> {
  if (!profileId) return;
  if (status === "failed" && isCredentialRejection(error)) {
    await db.rows(`update harness_profiles set credential_rejected_at = now() where id = $1`, [profileId]);
  } else if (status === "completed") {
    await db.rows(`update harness_profiles set credential_rejected_at = null where id = $1 and credential_rejected_at is not null`, [profileId]);
  }
}

/** The accounts whose credential a harness last refused. */
export async function rejectedAccounts(db: Db): Promise<ReadonlySet<string>> {
  const rows = await db.rows<Row>(`select id from harness_profiles where credential_rejected_at is not null`);
  return new Set(rows.map((row) => String(row.id)));
}

/** The account a turn that may choose runs on: the pinned one, unless its credential was refused and another's was not. */
export function usableAccount(pinned: string | null, configured: readonly string[], rejected: ReadonlySet<string>): string | null {
  if (pinned && !rejected.has(pinned)) return pinned;
  return configured.find((profile) => !rejected.has(profile)) ?? pinned;
}

/** `accounts` without the rejected ones; a harness left with none is left out. */
export function withoutRejected(accounts: HarnessAccounts, rejected: ReadonlySet<string>): HarnessAccounts {
  const usable = new Map<string, string[]>();
  for (const [harness, profiles] of accounts) {
    const kept = profiles.filter((profile) => !rejected.has(profile));
    if (kept.length) usable.set(harness, kept);
  }
  return usable;
}

export async function configuredAccounts(db: Db): Promise<HarnessAccounts> {
  // Oldest first, as clients list a harness's accounts, but one whose credential was refused goes last: "the first account" has to be one that works.
  const [listed, order] = await Promise.all([
    listAccounts(db),
    db.rows<Row>(`select id from harness_profiles order by (credential_rejected_at is not null), created_at asc, id asc`),
  ]);
  const position = new Map(order.map((row, index) => [String(row.id), index]));
  const at = (account: AccountView) => position.get(account.profileId ?? "") ?? Number.MAX_SAFE_INTEGER;
  const accounts = new Map<string, string[]>();
  for (const account of listed.sort((a, b) => at(a) - at(b))) {
    if (!account.profileId || !isConfiguredAccount(account)) continue;
    accounts.set(account.harnessId, [...(accounts.get(account.harnessId) ?? []), account.profileId]);
  }
  return accounts;
}
