/*
 * Subscription credential broker.
 *
 * The broker is the only process allowed to spend a vendor refresh token. It
 * lives in the always-on control plane (the API), keeps the encrypted refresh
 * token, owns one durable refresh lease per account, and mints short-lived
 * access tokens for workers. Workers never refresh locally: Grok reads a token
 * from `auth_provider_command`, Codex gets one through the app-server's
 * `chatgptAuthTokens` mode.
 *
 * This module is the shared vocabulary. It contains no token and no vendor
 * call; the API owns the exchange and the worker owns the two adapters.
 */

import type { HarnessBrokerProvider } from "./harnesses/types";
export type SubscriptionHarnessId = string;

/* ------------------------------------------------------------------ */
/* Billing                                                             */
/* ------------------------------------------------------------------ */

/**
 * How a run pays, stated before the harness starts.
 *
 * `subscription` draws on the user's own plan through the broker. `credits`
 * uses the profile's API key. Nothing chooses this at spend time: the setting
 * is resolved when the lease is granted, recorded on the run and labelled in
 * the app. A failed subscription refresh never switches to credits.
 */
export type BillingMode = "subscription" | "credits";

/** Where a run's billing choice came from; the label shows this beside the mode. */
export type BillingSource = "profile" | "project" | "default";

/**
 * Live evidence is a recorded test, not an assumption.
 *
 * Until a harness has a recorded live billing test, its subscription path is
 * unproven and the app must keep saying so. The enum is deliberately not a
 * boolean: `recorded` is only set by an explicit operator action after the
 * evidence exists.
 */
export type BillingEvidence = "unverified" | "recorded";

/* ------------------------------------------------------------------ */
/* Accounts                                                            */
/* ------------------------------------------------------------------ */

export type BrokerAccountStatus = "active" | "needs_reconnect" | "revoked";

/** Metadata Settings shows. Never a refresh token, access token or ciphertext. */
export interface BrokerAccountView {
  id: string;
  /** The profile this account was added as; null for an account from before accounts were profiles. */
  profileId: string | null;
  harnessId: SubscriptionHarnessId;
  harnessName: string;
  displayName: string;
  /** Vendor account id (`chatgptAccountId` for Codex). Not a secret. */
  accountId: string;
  planType: string | null;
  status: BrokerAccountStatus;
  statusReason: string | null;
  /** Human explanation of `statusReason`. */
  reconnectReason: string | null;
  /** The harness-level subscription evidence gate. */
  billingEvidence: BillingEvidence;
  /** What a run on this account is labelled, e.g. `Subscription usage (unverified)`. */
  billingLabel: string;
  accessTokenExpiresAt: string | null;
  lastRefreshAt: string | null;
  lastMintAt: string | null;
  revokedAt: string | null;
  createdAt: string;
  updatedAt: string;
}

/** One harness's broker readiness, including "no account is connected". */
export interface BrokerHarnessView {
  harnessId: SubscriptionHarnessId;
  harnessName: string;
  account: BrokerAccountView | null;
  /** Always present: the label the app shows when the harness has no account. */
  billingLabel: string;
  /** A clear action, or null when the account is healthy. */
  action: string | null;
}

export interface BrokerSettingsView {
  /** False when the API has no broker key at all; no account can mint. */
  available: boolean;
  /** Why it is unavailable, or the broker public key fingerprint when it is. */
  detail: string | null;
  /** The X25519 public key the native app seals the vault key to. */
  publicKey: string | null;
  /** True when the app has sealed the current vault key to the broker. */
  vaultKeySealed: boolean;
  accounts: BrokerAccountView[];
  harnesses: BrokerHarnessView[];
}

/* ------------------------------------------------------------------ */
/* Wire shapes                                                         */
/* ------------------------------------------------------------------ */

/** The one response the mint endpoint returns. It never contains a refresh token. */
export interface BrokerMintedToken {
  accessToken: string;
  /** ISO timestamp; derived from the vendor's `expires_in`, with a safety margin. */
  expiresAt: string;
  accountId: string;
  planType: string | null;
  harnessId: SubscriptionHarnessId;
  billing: "subscription";
  billingLabel: string;
}

/**
 * One account's short-lived mint capability, carried on a lease.
 *
 * The capability is bound to the lease: the API checks the lease is still
 * active, the runtime is still approved and the account generation matches.
 * The refresh token is never part of this block.
 */
export interface LeaseBrokerCapability {
  /** Endpoint on the control plane, resolved against the worker's control base. */
  mintPath: string;
  token: string;
  accountId: string;
  harnessId: SubscriptionHarnessId;
  generation: number;
}

/**
 * The billing decision attached to a lease before the harness spends anything.
 *
 * `label` is the fixed display wording so the worker, the app and the run row
 * cannot disagree. `accountId` is set only for a subscription run.
 */
export interface LeaseBilling {
  mode: BillingMode;
  label: string;
  source: BillingSource;
  accountId: string | null;
}

/* ------------------------------------------------------------------ */
/* Errors and budgets                                                  */
/* ------------------------------------------------------------------ */

export const BROKER_ERROR_CODES = [
  "broker_unavailable",
  "capability_invalid",
  "account_missing",
  "account_revoked",
  "account_needs_reconnect",
  "lease_lost",
  "vault_unavailable",
  "refresh_failed",
  "no_subscription_account",
] as const;
export type BrokerErrorCode = (typeof BROKER_ERROR_CODES)[number];

export interface BrokerErrorBody {
  code: BrokerErrorCode;
  message: string;
}

/* ------------------------------------------------------------------ */
/* Public vendor OAuth defaults                                        */
/* ------------------------------------------------------------------ */

/**
 * Public client settings for the two documented host-token paths.
 *
 * They are the same public clients the harness CLIs ship, so they are not
 * secrets. An account can override them (for a proxy or a disposable test).
 */
export type BrokerProviderDefaults = HarnessBrokerProvider;
