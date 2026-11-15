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

import { HARNESS_DEFINITIONS, harnessBrokerMethod, harnessShortName } from "./harnesses";

/** Harnesses with a broker sign-in method (a documented host-supplied-token path). */
export const SUBSCRIPTION_HARNESSES: readonly string[] = HARNESS_DEFINITIONS.filter((definition) =>
  (definition.credentials ?? []).some((method) => method.storage === "broker"),
).map((definition) => definition.id);
export type SubscriptionHarnessId = string;

export function isSubscriptionHarness(value: unknown): value is SubscriptionHarnessId {
  return typeof value === "string" && SUBSCRIPTION_HARNESSES.includes(value);
}

export function subscriptionHarnessName(harnessId: SubscriptionHarnessId): string {
  return harnessShortName(harnessId);
}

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

export const BILLING_MODES: readonly BillingMode[] = ["subscription", "credits"];

export function isBillingMode(value: unknown): value is BillingMode {
  return value === "subscription" || value === "credits";
}

/** Parse a stored setting without guessing: an unknown value is not billing. */
export function normalizeBillingMode(value: unknown): BillingMode | null {
  if (typeof value !== "string") return null;
  const text = value.trim().toLowerCase();
  return isBillingMode(text) ? text : null;
}

export function billingModeLabel(mode: BillingMode): string {
  return mode === "subscription" ? "Subscription usage" : "API credits";
}

export function billingModeDescription(mode: BillingMode): string {
  return mode === "subscription"
    ? "Draws on the subscription account connected to the credential broker."
    : "Billed per token against the profile's API key.";
}

/** Where a run's billing choice came from; the label shows this beside the mode. */
export type BillingSource = "profile" | "project" | "default";

export function billingSourceLabel(source: BillingSource): string {
  if (source === "profile") return "profile setting";
  if (source === "project") return "project setting";
  return "default";
}

/**
 * Read a profile's explicit choice.
 *
 * Only the canonical key is read: this is a new setting, so there is no legacy
 * spelling to tolerate, and an unknown value must not silently become
 * subscription spend.
 */
export function profileBillingMode(settings: unknown): BillingMode | null {
  if (!settings || typeof settings !== "object" || Array.isArray(settings)) return null;
  const record = settings as Record<string, unknown>;
  return normalizeBillingMode(record.billingMode ?? record.billing);
}

/** Read a project's explicit choice, tolerating a hand-edited legacy alias. */
export function projectBillingMode(configuration: unknown): BillingMode | null {
  if (!configuration || typeof configuration !== "object" || Array.isArray(configuration)) return null;
  const record = configuration as Record<string, unknown>;
  return normalizeBillingMode(record.billingMode ?? record.billing);
}

/**
 * Live evidence is a recorded test, not an assumption.
 *
 * Until a harness has a recorded live billing test, its subscription path is
 * unproven and the app must keep saying so. The enum is deliberately not a
 * boolean: `recorded` is only set by an explicit operator action after the
 * evidence exists.
 */
export type BillingEvidence = "unverified" | "recorded";

export function billingEvidenceLabel(evidence: BillingEvidence): string {
  return evidence === "recorded"
    ? "Live billing test recorded"
    : "Live billing test not recorded — credit-backed until proven";
}

/** The label a run or harness row shows for a subscription account. */
export function subscriptionBillingLabel(evidence: BillingEvidence): string {
  return evidence === "recorded" ? "Subscription usage" : "Subscription usage (unverified)";
}

/* ------------------------------------------------------------------ */
/* Accounts                                                            */
/* ------------------------------------------------------------------ */

export type BrokerAccountStatus = "active" | "needs_reconnect" | "revoked";

export function brokerAccountStatusLabel(status: BrokerAccountStatus): string {
  switch (status) {
    case "active":
      return "Connected";
    case "needs_reconnect":
      return "Needs reconnect";
    case "revoked":
      return "Revoked";
  }
}

/**
 * The one in-app instruction after a refused or failed refresh.
 *
 * It never suggests switching to API credits: moving to credits after a
 * subscription failure is the user's explicit choice, not a fallback.
 */
export function reconnectInstruction(harnessId: SubscriptionHarnessId): string {
  const name = subscriptionHarnessName(harnessId);
  return `Sign in to ${name} again, then reconnect the account in Settings. Runs on this account are paused until you do; they will not retry or switch to API credits.`;
}

/** Why the account needs a reconnect, when the broker knows. Kept free of token text. */
export function reconnectReasonLabel(code: string | null | undefined): string {
  switch (code) {
    case "refresh_token_reused":
      return "The refresh token was already used (a second refresher spent it).";
    case "refresh_token_expired":
      return "The refresh token expired.";
    case "refresh_token_invalidated":
      return "The vendor revoked the refresh token.";
    case "refresh_rejected":
      return "The vendor refused the refresh.";
    case "crash_during_refresh":
      return "Autopilot stopped during a refresh, so the rotated token could not be saved.";
    case "vault_unavailable":
      return "The broker could not open the vault key.";
    default:
      return "The last refresh did not succeed.";
  }
}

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

/**
 * The broker is down: new runs and refreshes fail, while an in-flight run that
 * already holds a valid token finishes.
 */
export const BROKER_UNAVAILABLE_MESSAGE =
  "The credential broker is unavailable, so a subscription token cannot be minted. Runs that already hold a valid token continue; new runs and refreshes wait until the broker is back. Autopilot did not fall back to API credits.";

export function brokerErrorMessage(code: BrokerErrorCode, detail?: string | null): string {
  switch (code) {
    case "broker_unavailable":
      return BROKER_UNAVAILABLE_MESSAGE;
    case "capability_invalid":
      return "This run's broker capability is invalid or expired. Start a new run.";
    case "account_missing":
      return "No subscription account is connected to the credential broker for this harness.";
    case "account_revoked":
      return "The subscription account was revoked. Sign in again and reconnect it in Settings; runs on this account will not retry or switch to API credits.";
    case "account_needs_reconnect":
      return detail ?? "The subscription account needs a reconnect before it can mint a token.";
    case "lease_lost":
      return "The broker refresh lease was lost, so it stopped instead of racing another refresher.";
    case "vault_unavailable":
      return "The broker cannot open the credential vault key. Seal the vault key to the broker in Settings.";
    case "refresh_failed":
      return detail ?? "The subscription refresh failed.";
    case "no_subscription_account":
      return "This run is set to subscription usage, but no subscription account is connected.";
  }
}

/**
 * Budgets the two adapters must answer within. The vendor kills a slow Grok
 * helper after a few seconds and Codex waits about ten for a refresh reply, so
 * the broker call is bounded below both.
 */
export const GROK_HELPER_BUDGET_MS = 4_000;
export const CODEX_REFRESH_BUDGET_MS = 8_000;

/** A minted access token is used for at most this long if the vendor omits `expires_in`. */
export const DEFAULT_ACCESS_TOKEN_TTL_MS = 45 * 60_000;
/** Refresh a little before the vendor's expiry rather than racing it. */
export const ACCESS_TOKEN_SAFETY_MARGIN_MS = 60_000;

/** The AAD used when a refresh token is encrypted under the install vault key. */
export const BROKER_REFRESH_AAD = "autopilot.harness-credential.v1";

/* ------------------------------------------------------------------ */
/* Public vendor OAuth defaults                                        */
/* ------------------------------------------------------------------ */

/**
 * Public client settings for the two documented host-token paths.
 *
 * They are the same public clients the harness CLIs ship, so they are not
 * secrets. An account can override them (for a proxy or a disposable test).
 */
export interface BrokerProviderDefaults {
  tokenEndpoint: string;
  clientId: string;
  scope: string | null;
}

export const BROKER_PROVIDER_DEFAULTS: Record<SubscriptionHarnessId, BrokerProviderDefaults> = Object.fromEntries(
  SUBSCRIPTION_HARNESSES.flatMap((id) => {
    const provider = harnessBrokerMethod(id)?.broker;
    return provider ? [[id, provider]] : [];
  }),
);

/** Vendor error codes that are terminal: the account must reconnect. */
export const TERMINAL_REFRESH_ERROR_CODES = [
  "refresh_token_reused",
  "refresh_token_expired",
  "refresh_token_invalidated",
  "invalid_grant",
] as const;

export function isTerminalRefreshError(code: string | null | undefined): boolean {
  return typeof code === "string" && (TERMINAL_REFRESH_ERROR_CODES as readonly string[]).includes(code);
}

/** A stable, non-secret reason code from a vendor response body. */
export function vendorRefreshErrorCode(body: unknown): string {
  if (body && typeof body === "object") {
    const record = body as Record<string, unknown>;
    const nested = record.error && typeof record.error === "object" ? (record.error as Record<string, unknown>) : null;
    for (const value of [record.code, record.error, nested?.code, nested?.type]) {
      if (typeof value === "string" && value.trim()) return value.trim();
    }
  }
  return "refresh_rejected";
}
