/*
 * Accounts: what Settings → Accounts lists and Add account creates.
 *
 * An account is a harness profile plus the credential it runs with: a vault
 * token or key, or a broker subscription lineage. Every approved computer can
 * use it. A profile imported from a computer's own config folder, with no
 * stored credential, is still listed, as local to that computer.
 */

import type { BillingMode } from "./credential-broker";

export type AccountKind = "vault" | "broker" | "local";
export type AccountStatus = "ready" | "needs_reconnect" | "revoked" | "no_credential";

/** What kind of account a profile is and whether it can be used, as far as the control plane knows. */
export interface AccountState {
  kind: AccountKind;
  status: AccountStatus;
}

/**
 * Whether an account is configured: it has a credential stored through its
 * harness (a vault token or key, or a connected subscription) that is in
 * working order. Only a configured account is offered for a run, because it
 * is the only kind every approved computer can use. A config found on, or
 * imported from, one computer is a candidate to set up, not an account.
 */
export function isConfiguredAccount(account: AccountState | null | undefined): boolean {
  return Boolean(account) && account!.kind !== "local" && account!.status === "ready";
}

export interface AccountView {
  /** The profile id, which runs and projects pin; null for a subscription connected before accounts were profiles. */
  profileId: string | null;
  harnessId: string;
  harnessName: string;
  name: string;
  /** The credential method it was added with (`HarnessCredentialMethod.id`), when known. */
  methodId: string | null;
  methodLabel: string | null;
  /** How runs on it pay; null for a local login, which pays however that login does. */
  billing: BillingMode | null;
  kind: AccountKind;
  status: AccountStatus;
  /** Why it needs attention, in a sentence. */
  detail: string | null;
  /** The vendor plan, when known ("plus"). */
  plan: string | null;
  /** The broker account behind a subscription, for reconnect and revoke. */
  brokerAccountId: string | null;
  /** The computer folder a local account was imported from. */
  sourcePath: string | null;
}
