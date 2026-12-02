/*
 * The credential broker.
 *
 * One refresher per subscription account, inside the always-on API process.
 * The vendor refresh token is single-use, so the broker:
 *
 *  - keeps the only copy of the refresh token, encrypted under the install
 *    vault key (the same #262 XChaCha20-Poly1305 envelope as every credential);
 *  - opens the vault key from an envelope sealed to an X25519 secret held
 *    outside Postgres (`AUTOPILOT_BROKER_SECRET_KEY`), never from a row;
 *  - takes one durable refresh lease per account and stops if it loses it;
 *  - writes an in-flight attempt before calling the vendor, so a crash between
 *    rotation and persist becomes `needs_reconnect` instead of a replay;
 *  - mints short-lived access tokens for a lease-bound capability, and never
 *    returns the refresh token;
 *  - records which run/worker asked for which account, never the token.
 *
 * Workers are clients. Nothing here proxies inference: a worker still calls the
 * vendor directly with the minted access token.
 */

import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import {
  harnessCredentialMethods,
  ACCESS_TOKEN_SAFETY_MARGIN_MS,
  billingModeLabel,
  brokerErrorMessage,
  brokerProviderDefaults,
  type BrokerProviderDefaults,
  DEFAULT_ACCESS_TOKEN_TTL_MS,
  isBillingMode,
  isCredentialCiphertext,
  isSealedBoxEnvelope,
  isSubscriptionHarness,
  isTerminalRefreshError,
  normalizeBillingMode,
  profileBillingMode,
  projectBillingMode,
  reconnectInstruction,
  reconnectReasonLabel,
  sealedBoxPublicKey,
  subscriptionBillingLabel,
  subscriptionHarnessName,
  subscriptionHarnesses,
  vendorRefreshErrorCode,
  type BillingEvidence,
  type BillingMode,
  type BillingSource,
  type BrokerAccountStatus,
  type BrokerAccountView,
  type BrokerHarnessView,
  type BrokerMintedToken,
  type BrokerSettingsView,
  type CredentialCiphertext,
  type LeaseBilling,
  type LeaseBrokerCapability,
  type SealedBoxEnvelope,
  type SubscriptionHarnessId,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import {
  decryptHarnessCredential,
  encryptHarnessCredential,
  openSealedVaultKey,
} from "@autopilot/contracts";
import { newId } from "./ids";
import { recordAudit, SETTINGS_ACTOR } from "./settings-audit";
import { INSTALL_VAULT_ID } from "./vault-constants";

type Row = Record<string, any>;

/** The single sealed vault-key row. */
const BROKER_VAULT_ROW = "broker_install";
/** Identifies this API process as a refresh-lease owner. */
export const BROKER_OWNER_ID = newId("broker_owner");
/** A refresh lease must be renewed before the vendor budget can exceed it. */
const REFRESH_LEASE_SECONDS = 30;

export type BrokerResult<T> = ({ ok: true } & T) | { ok: false; code: string; error: string };

/* ------------------------------------------------------------------ */
/* Identity and keys                                                   */
/* ------------------------------------------------------------------ */

function secretFrom(name: string, env: NodeJS.ProcessEnv): string | null {
  const file = env[`${name}_FILE`]?.trim();
  if (file) {
    try {
      const value = readFileSync(file, "utf8").trim();
      return value || null;
    } catch {
      return null;
    }
  }
  const value = env[name]?.trim();
  return value || null;
}

/**
 * The X25519 secret that opens the sealed vault key.
 *
 * It is deliberately an environment (or `_FILE`) secret, never a database
 * column: a stolen database backup and a stolen sealed envelope still do not
 * refresh anything. Returns null when the install has not configured a broker,
 * which is reported as `broker_unavailable`, not guessed.
 */
export function loadBrokerSecretKey(env: NodeJS.ProcessEnv = process.env): string | null {
  const raw = secretFrom("AUTOPILOT_BROKER_SECRET_KEY", env);
  if (!raw) return null;
  // Same 32-byte base64url shape as a runtime identity key and a vault key.
  if (!/^[A-Za-z0-9_-]{43}$/.test(raw)) return null;
  return raw;
}

export async function brokerPublicKey(secretKey: string): Promise<string> {
  return sealedBoxPublicKey(secretKey);
}

function fingerprint(publicKey: string | null): string | null {
  if (!publicKey) return null;
  return `bkfp-${createHash("sha256").update(`autopilot.broker-key.v1:${publicKey}`).digest("hex").slice(0, 20)}`;
}

/** The native app seals the current vault key to this endpoint's public key. */
export async function brokerIdentity(
  env: NodeJS.ProcessEnv = process.env,
): Promise<{ secretKey: string; publicKey: string; fingerprint: string } | null> {
  const secretKey = loadBrokerSecretKey(env);
  if (!secretKey) return null;
  const publicKey = await brokerPublicKey(secretKey);
  return { secretKey, publicKey, fingerprint: fingerprint(publicKey) ?? "" };
}

/* ------------------------------------------------------------------ */
/* Rows                                                                */
/* ------------------------------------------------------------------ */

function asStatus(value: unknown): BrokerAccountStatus {
  return value === "needs_reconnect" || value === "revoked" ? value : "active";
}

function asEvidence(value: unknown): BillingEvidence {
  return value === "recorded" ? "recorded" : "unverified";
}

function mapAccount(row: Row): BrokerAccountView {
  const harnessId = String(row.harness_id);
  const status = asStatus(row.status);
  const evidence = asEvidence(row.billing_evidence);
  const reason = typeof row.status_reason === "string" ? row.status_reason : null;
  return {
    id: String(row.id),
    profileId: typeof row.profile_id === "string" && row.profile_id ? row.profile_id : null,
    harnessId,
    harnessName: subscriptionHarnessName(harnessId),
    displayName:
      typeof row.display_name === "string" && row.display_name.trim()
        ? row.display_name
        : subscriptionHarnessName(harnessId),
    accountId: String(row.account_id ?? ""),
    planType: typeof row.plan_type === "string" ? row.plan_type : null,
    status,
    statusReason: reason,
    reconnectReason: status === "needs_reconnect" ? reconnectReasonLabel(reason) : null,
    billingEvidence: evidence,
    billingLabel: subscriptionBillingLabel(evidence),
    accessTokenExpiresAt: toIso(row.access_expires_at),
    lastRefreshAt: toIso(row.last_refresh_at),
    lastMintAt: toIso(row.last_mint_at),
    revokedAt: toIso(row.revoked_at),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
  };
}

function actionFor(account: BrokerAccountView | null): string | null {
  if (!account) return "Connect a subscription account";
  if (account.status === "active") return null;
  if (account.status === "revoked") return "Connect a new subscription account";
  return reconnectInstruction(account.harnessId);
}

/** The Settings read: metadata only, no ciphertext and no token. */
export async function getBrokerSettings(
  db: Db,
  env: NodeJS.ProcessEnv = process.env,
): Promise<BrokerSettingsView> {
  const identity = await brokerIdentity(env);
  const [rows, sealed] = await Promise.all([
    db.rows<Row>(`select * from broker_accounts order by harness_id, created_at`),
    db.one<Row>(`select * from broker_vault_keys where id = $1`, [BROKER_VAULT_ROW]),
  ]);
  const accounts = rows.map(mapAccount);
  const harnesses: BrokerHarnessView[] = subscriptionHarnesses().map((harnessId) => {
    const candidates = accounts.filter((account) => account.harnessId === harnessId);
    const account =
      candidates.find((candidate) => candidate.status === "active") ??
      candidates.find((candidate) => candidate.status === "needs_reconnect") ??
      candidates[0] ??
      null;
    return {
      harnessId,
      harnessName: subscriptionHarnessName(harnessId),
      account,
      billingLabel: account ? account.billingLabel : billingModeLabel("credits"),
      action: actionFor(account),
    };
  });
  return {
    available: identity !== null,
    detail: identity
      ? null
      : "Set AUTOPILOT_BROKER_SECRET_KEY (or _FILE) in the API environment to start the credential broker.",
    publicKey: identity?.publicKey ?? null,
    vaultKeySealed: Boolean(sealed && isSealedBoxEnvelope(sealed.envelope)),
    accounts,
    harnesses,
  };
}

/* ------------------------------------------------------------------ */
/* Enrolment, reconnect, revocation and vault sealing                  */
/* ------------------------------------------------------------------ */

export interface SaveBrokerAccountInput {
  harnessId: unknown;
  displayName?: unknown;
  accountId: unknown;
  planType?: unknown;
  /** The profile this account is added as (Add account creates it first). */
  profileId?: unknown;
  ciphertext: unknown;
  tokenEndpoint?: unknown;
  clientId?: unknown;
  oauthScope?: unknown;
}

function text(value: unknown, max = 300): string {
  return typeof value === "string" ? value.trim().slice(0, max) : "";
}

/**
 * Store one subscription account.
 *
 * The refresh token arrives as the native app's ciphertext under the install
 * vault key. This function never sees the token; it validates the envelope and
 * records which account it belongs to. Re-enrolling the same vendor account is
 * the reconnect path: it clears the failure state and bumps the generation so
 * leases issued before the reconnect cannot mint.
 */
export async function saveBrokerAccount(
  db: Db,
  input: SaveBrokerAccountInput,
): Promise<BrokerResult<{ account: BrokerAccountView }>> {
  if (!isSubscriptionHarness(input.harnessId)) {
    return { ok: false, code: "account_missing", error: "Only Codex and Grok support subscription accounts" };
  }
  const harnessId = input.harnessId;
  const accountId = text(input.accountId, 200);
  if (!accountId) {
    return { ok: false, code: "account_missing", error: "The vendor account id is required" };
  }
  if (!isCredentialCiphertext(input.ciphertext)) {
    return { ok: false, code: "account_missing", error: "The refresh token must be the native app's ciphertext envelope" };
  }
  if (!(await db.one(`select 1 as present from credential_vaults where id = $1`, [INSTALL_VAULT_ID]))) {
    return { ok: false, code: "vault_unavailable", error: "Create the vault in the native app before connecting a subscription account" };
  }

  const existing = await db.one<Row>(
    `select id, revoked_at from broker_accounts where harness_id = $1 and account_id = $2`,
    [harnessId, accountId],
  );
  const id = existing?.id ? String(existing.id) : newId("bracct");
  const reused = Boolean(existing);
  const displayName = text(input.displayName, 120) || `${subscriptionHarnessName(harnessId)} account`;
  const planType = text(input.planType, 60) || null;
  const defaults = brokerProviderDefaults(harnessId);
  const endpoint = text(input.tokenEndpoint, 500) || defaults?.tokenEndpoint || "";
  const clientId = text(input.clientId, 200) || defaults?.clientId || "";
  const scope = text(input.oauthScope, 300) || (defaults?.scope ?? null);
  const profileId = text(input.profileId, 120) || null;
  if (profileId) {
    const profile = await db.one<Row>(`select harness_id from harness_profiles where id = $1`, [profileId]);
    if (!profile || String(profile.harness_id) !== harnessId) {
      return { ok: false, code: "account_missing", error: "The account's profile does not exist for this harness" };
    }
  }

  await db.tx(async (inner) => {
    await inner.rows(
      `insert into broker_accounts
         (id, harness_id, display_name, account_id, plan_type, vault_id, ciphertext,
          token_endpoint, client_id, oauth_scope, status, status_reason,
          access_ciphertext, access_expires_at, generation, revoked_at, profile_id)
       values ($1,$2,$3,$4,$5,$6,$7::jsonb,
               $8,$9,$10,'active',null,null,null,1,null,$11)
       on conflict (harness_id, account_id) do update set
         profile_id = coalesce(excluded.profile_id, broker_accounts.profile_id),
         display_name = excluded.display_name,
         plan_type = excluded.plan_type,
         ciphertext = excluded.ciphertext,
         token_endpoint = excluded.token_endpoint,
         client_id = excluded.client_id,
         oauth_scope = excluded.oauth_scope,
         status = 'active',
         status_reason = null,
         access_ciphertext = null,
         access_expires_at = null,
         generation = broker_accounts.generation + 1,
         revoked_at = null,
         updated_at = now()`,
      [
        id,
        harnessId,
        displayName,
        accountId,
        planType,
        INSTALL_VAULT_ID,
        JSON.stringify(input.ciphertext),
        endpoint,
        clientId,
        scope,
        profileId,
      ],
    );
    // The old lineage is gone; a stale lease must not refresh behind the new
    // one. Attempts keep their history but stop being in flight.
    await inner.rows(
      `update broker_refresh_attempts set outcome = 'abandoned', committed_at = now()
        where account_id = $1 and outcome = 'in_flight'`,
      [id],
    );
    await inner.rows(`delete from broker_refresh_leases where account_id = $1`, [id]);
    await recordAudit(inner, {
      action: reused ? "broker.account.reconnect" : "broker.account.create",
      subjectKind: "broker",
      subjectId: id,
      subjectLabel: `${subscriptionHarnessName(harnessId)} · ${displayName}`,
      detail: { harnessId, accountId },
    });
  });

  const row = await db.one<Row>(`select * from broker_accounts where id = $1`, [id]);
  if (!row) return { ok: false, code: "account_missing", error: "The account could not be read after saving" };
  return { ok: true, account: mapAccount(row) };
}

/** Mark the account revoked and destroy the refresh-token ciphertext. */
export async function revokeBrokerAccount(db: Db, id: string): Promise<BrokerResult<{ account: BrokerAccountView }>> {
  const row = await db.one<Row>(`select * from broker_accounts where id = $1`, [id]);
  if (!row) return { ok: false, code: "account_missing", error: "Unknown subscription account" };
  await db.tx(async (inner) => {
    await inner.rows(
      `update broker_accounts
          set status = 'revoked', status_reason = 'revoked', revoked_at = now(),
              ciphertext = null, access_ciphertext = null, access_expires_at = null,
              generation = generation + 1, updated_at = now()
        where id = $1`,
      [id],
    );
    await inner.rows(`delete from broker_refresh_leases where account_id = $1`, [id]);
    await inner.rows(
      `update broker_refresh_attempts set outcome = 'abandoned', committed_at = now()
        where account_id = $1 and outcome = 'in_flight'`,
      [id],
    );
    await recordAudit(inner, {
      action: "broker.account.revoke",
      subjectKind: "broker",
      subjectId: id,
      subjectLabel: `${subscriptionHarnessName(row.harness_id as SubscriptionHarnessId)} · ${row.display_name ?? ""}`,
      detail: { harnessId: row.harness_id, accountId: row.account_id },
    });
  });
  const updated = await db.one<Row>(`select * from broker_accounts where id = $1`, [id]);
  if (!updated) return { ok: false, code: "account_missing", error: "The account could not be read after revoking" };
  return { ok: true, account: mapAccount(updated) };
}

/**
 * Record that a live billing test passed for this harness.
 *
 * This is deliberately an explicit operator action, never inferred from a
 * successful mint: a token that is accepted does not prove how the vendor
 * billed it. Until this is called, the app keeps labelling the harness
 * credit-backed.
 */
export async function recordBillingEvidence(
  db: Db,
  id: string,
): Promise<BrokerResult<{ account: BrokerAccountView }>> {
  const row = await db.one<Row>(`select * from broker_accounts where id = $1`, [id]);
  if (!row) return { ok: false, code: "account_missing", error: "Unknown subscription account" };
  await db.tx(async (inner) => {
    await inner.rows(
      `update broker_accounts
          set billing_evidence = 'recorded', live_billing_tested_at = now(), updated_at = now()
        where id = $1`,
      [id],
    );
    await recordAudit(inner, {
      action: "broker.account.billing-evidence",
      subjectKind: "broker",
      subjectId: id,
      subjectLabel: `${subscriptionHarnessName(row.harness_id as SubscriptionHarnessId)} · ${row.display_name ?? ""}`,
      detail: { harnessId: row.harness_id, accountId: row.account_id },
    });
  });
  const updated = await db.one<Row>(`select * from broker_accounts where id = $1`, [id]);
  if (!updated) return { ok: false, code: "account_missing", error: "The account could not be read after recording evidence" };
  return { ok: true, account: mapAccount(updated) };
}

/**
 * Store the vault key sealed to the broker's public key.
 *
 * The API never receives the plaintext vault key in a request body; it receives
 * a sealed envelope and opens it only in memory with the environment secret.
 */
export async function saveBrokerVaultKey(
  db: Db,
  input: { envelope: unknown; fingerprint?: unknown },
): Promise<BrokerResult<{ fingerprint: string | null }>> {
  if (!isSealedBoxEnvelope(input.envelope)) {
    return { ok: false, code: "vault_unavailable", error: "The sealed vault key is malformed" };
  }
  const fp = typeof input.fingerprint === "string" ? input.fingerprint.trim().slice(0, 200) : null;
  await db.tx(async (inner) => {
    await inner.rows(
      `insert into broker_vault_keys (id, envelope, fingerprint)
       values ($1,$2::jsonb,$3)
       on conflict (id) do update set envelope = excluded.envelope, fingerprint = excluded.fingerprint, updated_at = now()`,
      [BROKER_VAULT_ROW, JSON.stringify(input.envelope), fp],
    );
    await recordAudit(inner, {
      action: "broker.vault.seal",
      subjectKind: "vault",
      subjectId: BROKER_VAULT_ROW,
      subjectLabel: "Credential broker",
      detail: { fingerprint: fp },
    });
  });
  return { ok: true, fingerprint: fp };
}

/** The install vault key, opened in memory. Null when it is not sealed/readable. */
export async function openBrokerVaultKey(
  db: Db,
  env: NodeJS.ProcessEnv = process.env,
): Promise<{ ok: true; vaultKey: string } | { ok: false; code: string; error: string }> {
  const identity = await brokerIdentity(env);
  if (!identity) {
    return { ok: false, code: "broker_unavailable", error: brokerErrorMessage("broker_unavailable") };
  }
  const row = await db.one<Row>(`select * from broker_vault_keys where id = $1`, [BROKER_VAULT_ROW]);
  if (!row || !isSealedBoxEnvelope(row.envelope)) {
    return {
      ok: false,
      code: "vault_unavailable",
      error: "The broker has no sealed vault key. Seal it from the native app before minting.",
    };
  }
  try {
    const vaultKey = await openSealedVaultKey(row.envelope as SealedBoxEnvelope, identity.secretKey);
    return { ok: true, vaultKey };
  } catch {
    return {
      ok: false,
      code: "vault_unavailable",
      error: "The broker could not open the sealed vault key; the broker key changed or the vault was rotated. Seal it again.",
    };
  }
}

/* ------------------------------------------------------------------ */
/* Billing resolution                                                  */
/* ------------------------------------------------------------------ */

export interface BillingResolutionInput {
  adapter: string;
  /** The profile (account) the run uses; its own billing comes first. */
  profileId?: string | null;
  profileSettings?: unknown;
  projectConfiguration?: unknown;
}

/** How a run on a harness the broker does not serve pays: whatever it signs in with. */
export const OWN_SIGN_IN_LABEL = "Harness sign-in";

/** Whether a recorded run is known to pay with an API key, rather than a sign-in that may be a subscription. */
export function billedToApiCredits(run: { billing_mode?: unknown; billing_label?: unknown }): boolean {
  return run.billing_mode === "credits" && run.billing_label !== OWN_SIGN_IN_LABEL;
}

export interface ResolvedBilling {
  billing: LeaseBilling;
  account: Row | null;
}

/**
 * Decide how a run pays, before it is leased.
 *
 * Profile beats project; an absent setting is the explicit `credits` default,
 * never a silent subscription. On a harness the broker does not serve, that
 * default is labelled as the harness's own sign-in: only an API-key credential
 * or an explicit setting is known to be API credits. A subscription run needs a healthy broker
 * account now: if the account is missing or needs a reconnect, the run fails
 * with the reconnect instruction and does not switch to API credits.
 */
export async function resolveBilling(
  db: Db,
  input: BillingResolutionInput,
): Promise<BrokerResult<ResolvedBilling>> {
  const linked = input.profileId
    ? await db.one<Row>(
        `select * from broker_accounts where profile_id = $1 and status <> 'revoked' order by created_at limit 1`,
        [input.profileId],
      )
    : null;
  // An account says how it pays: a subscription sign-in bills the
  // subscription, an API key bills credits, whatever the default says.
  const fromProfile =
    profileBillingMode(input.profileSettings) ??
    (linked ? "subscription" : await accountKeyBilling(db, input.profileId));
  const fromProject = projectBillingMode(input.projectConfiguration);
  const mode: BillingMode = fromProfile ?? fromProject ?? "credits";
  const source: BillingSource = fromProfile ? "profile" : fromProject ? "project" : "default";

  if (mode === "credits") {
    const ownSignIn = source === "default" && !isSubscriptionHarness(input.adapter);
    return {
      ok: true,
      billing: { mode, label: ownSignIn ? OWN_SIGN_IN_LABEL : billingModeLabel("credits"), source, accountId: null },
      account: null,
    };
  }

  if (!isSubscriptionHarness(input.adapter)) {
    // A project-wide "subscription usage" is about the harnesses the broker
    // serves. The others (Claude with its own or vault sign-in, API-key
    // harnesses) keep their own sign-in rather than failing every run in the
    // project. A profile that asks for broker subscription explicitly is still
    // refused, since that request cannot be met.
    if (source === "project") {
      return {
        ok: true,
        billing: { mode: "credits", label: OWN_SIGN_IN_LABEL, source, accountId: null },
        account: null,
      };
    }
    return {
      ok: false,
      code: "no_subscription_account",
      error: `Subscription usage through the broker is only available for Codex and Grok; ${input.adapter} uses its own sign-in.`,
    };
  }
  // The run's own account first; otherwise an account not added as a profile
  // (connected before accounts were profiles), then any account of the harness.
  const account =
    linked ??
    (await db.one<Row>(
      `select * from broker_accounts where harness_id = $1 and status <> 'revoked'
        order by (profile_id is null) desc, created_at limit 1`,
      [input.adapter],
    ));
  if (!account) {
    return {
      ok: false,
      code: "no_subscription_account",
      error: `This run is set to subscription usage, but no ${subscriptionHarnessName(input.adapter)} account is connected to the credential broker. Connect one in Settings or set the run to API credits.`,
    };
  }
  if (account.status !== "active") {
    return {
      ok: false,
      code: "account_needs_reconnect",
      error: `${subscriptionHarnessName(input.adapter)} needs a reconnect: ${reconnectReasonLabel(
        typeof account.status_reason === "string" ? account.status_reason : null,
      )} ${reconnectInstruction(input.adapter)}`,
    };
  }
  const evidence = asEvidence(account.billing_evidence);
  return {
    ok: true,
    billing: {
      mode: "subscription",
      label: subscriptionBillingLabel(evidence),
      source,
      accountId: String(account.id),
    },
    account,
  };
}

/** A lease-bound mint capability; null for a credits run. */
export async function issueBrokerCapability(
  db: Db,
  input: { leaseId: string; billing: LeaseBilling; account: Row | null; turnId?: string; turnTable?: "chat_turns" | "node_turns" },
): Promise<LeaseBrokerCapability | null> {
  if (input.billing.mode !== "subscription" || !input.account) return null;
  const token = randomBytes(32).toString("base64url");
  const generation = Number(input.account.generation ?? 1);
  // A workstream run holds a `leases` row; a chat turn keeps its lease on the turn.
  await db.rows(
    input.turnId
      ? `update ${input.turnTable ?? "chat_turns"} set broker_token = $2, broker_account_id = $3, broker_generation = $4 where id = $1`
      : `update leases set broker_token = $2, broker_account_id = $3, broker_generation = $4 where id = $1`,
    [input.turnId ?? input.leaseId, token, String(input.account.id), generation],
  );
  return {
    mintPath: "/api/broker/mint",
    token,
    accountId: String(input.account.id),
    harnessId: input.account.harness_id as SubscriptionHarnessId,
    generation,
  };
}

/** `credits` when the profile holds an API key (a credits method), else null. */
async function accountKeyBilling(db: Db, profileId: string | null | undefined): Promise<BillingMode | null> {
  if (!profileId) return null;
  const rows = await db.rows<Row>(`select kind from harness_credentials where profile_id = $1`, [profileId]);
  const methods = harnessCredentialMethods();
  return rows.some((row) => methods.find((method) => method.kind === row.kind)?.billing === "credits")
    ? "credits"
    : null;
}

/**
 * Billing and the mint capability for a claimed chat turn (design, planning,
 * breakout), by the same rule as a workstream run: the profile's setting beats
 * the project's, an absent one is credits, and a subscription turn needs a
 * healthy account now and never falls back to credits.
 */
export async function billChatTurn(
  db: Db,
  input: {
    turnId: string;
    /** The table the turn lives in: a node turn is not a chat turn. */
    turnTable?: "chat_turns" | "node_turns";
    leaseId: string;
    adapter: string;
    profileId?: string | null;
    profileSettings?: unknown;
    projectConfiguration?: unknown;
  },
): Promise<BrokerResult<{ billing: LeaseBilling; broker: LeaseBrokerCapability | null }>> {
  const resolved = await resolveBilling(db, {
    adapter: input.adapter,
    profileId: input.profileId,
    profileSettings: input.profileSettings,
    projectConfiguration: input.projectConfiguration,
  });
  if (!resolved.ok) return resolved;
  const broker = await issueBrokerCapability(db, {
    leaseId: input.leaseId,
    turnId: input.turnId,
    turnTable: input.turnTable,
    billing: resolved.billing,
    account: resolved.account,
  });
  return { ok: true, billing: resolved.billing, broker };
}

/* ------------------------------------------------------------------ */
/* Vendor exchange                                                     */
/* ------------------------------------------------------------------ */

export interface RefreshExchangeInput {
  tokenEndpoint: string;
  clientId: string;
  scope: string | null;
  refreshToken: string;
  /** Where the vendor's id token names the account and plan, when the harness says it does. */
  identity?: BrokerProviderDefaults["identity"];
  fetchImpl?: typeof fetch;
  timeoutMs?: number;
}

export interface RefreshExchangeResult {
  accessToken: string;
  refreshToken: string | null;
  expiresInSeconds: number | null;
  accountId: string | null;
  planType: string | null;
}

export class VendorRefreshError extends Error {
  readonly code: string;
  readonly terminal: boolean;
  readonly status: number | null;

  constructor(code: string, status: number | null, message: string, terminal: boolean) {
    super(message);
    this.name = "VendorRefreshError";
    this.code = code;
    this.status = status;
    this.terminal = terminal;
  }
}

function decodeJwtClaims(token: unknown): Record<string, unknown> {
  if (typeof token !== "string" || !token.includes(".")) return {};
  const payload = token.split(".")[1];
  if (!payload) return {};
  try {
    const parsed = JSON.parse(Buffer.from(payload, "base64url").toString("utf8")) as unknown;
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {};
  } catch {
    return {};
  }
}

/** The account and plan an id token names, read from the claim the harness's definition points at. */
export function identityFromIdToken(
  idToken: unknown,
  identity: BrokerProviderDefaults["identity"],
): { accountId: string | null; planType: string | null } {
  const held = identity ? decodeJwtClaims(idToken)[identity.claim] : null;
  if (!identity || !held || typeof held !== "object" || Array.isArray(held)) return { accountId: null, planType: null };
  const record = held as Record<string, unknown>;
  const text = (key: string) => (typeof record[key] === "string" ? (record[key] as string) : null);
  return { accountId: text(identity.accountId), planType: text(identity.planType) };
}

/**
 * One OAuth refresh_token grant. The only function that sends a refresh token
 * to a vendor; it never logs the request or the response body.
 */
export async function exchangeRefreshToken(input: RefreshExchangeInput): Promise<RefreshExchangeResult> {
  const form = new URLSearchParams({
    grant_type: "refresh_token",
    refresh_token: input.refreshToken,
    client_id: input.clientId,
  });
  if (input.scope) form.set("scope", input.scope);
  const fetchImpl = input.fetchImpl ?? fetch;
  let response: Response;
  try {
    response = await fetchImpl(input.tokenEndpoint, {
      method: "POST",
      headers: {
        "content-type": "application/x-www-form-urlencoded",
        accept: "application/json",
      },
      body: form.toString(),
      signal: AbortSignal.timeout(input.timeoutMs ?? 8_000),
    });
  } catch (err) {
    throw new VendorRefreshError(
      "refresh_rejected",
      null,
      `the vendor token endpoint could not be reached${err instanceof Error && err.name === "TimeoutError" ? " before the broker budget" : ""}`,
      false,
    );
  }

  const text = await response.text();
  let body: unknown = null;
  try {
    body = text ? (JSON.parse(text) as unknown) : null;
  } catch {
    body = null;
  }
  if (!response.ok) {
    const code = vendorRefreshErrorCode(body);
    throw new VendorRefreshError(
      code,
      response.status,
      `the vendor refused the refresh (${code})`,
      isTerminalRefreshError(code) || response.status === 400 || response.status === 401,
    );
  }
  const record = body && typeof body === "object" ? (body as Record<string, unknown>) : {};
  const accessToken = typeof record.access_token === "string" ? record.access_token : "";
  if (!accessToken) {
    throw new VendorRefreshError("refresh_rejected", response.status, "the vendor returned no access token", false);
  }
  const idToken = typeof record.id_token === "string" ? record.id_token : null;
  const identity = identityFromIdToken(idToken, input.identity);
  const expiresIn = Number(record.expires_in);
  return {
    accessToken,
    refreshToken: typeof record.refresh_token === "string" && record.refresh_token ? record.refresh_token : null,
    expiresInSeconds: Number.isFinite(expiresIn) && expiresIn > 0 ? Math.floor(expiresIn) : null,
    accountId: identity.accountId,
    planType: identity.planType,
  };
}

/* ------------------------------------------------------------------ */
/* Mint                                                               */
/* ------------------------------------------------------------------ */

export interface BrokerDeps {
  env?: NodeJS.ProcessEnv;
  fetchImpl?: typeof fetch;
  timeoutMs?: number;
  waitMs?: number;
  sleep?: (ms: number) => Promise<void>;
  /** The caller got a 401 with its current token; spend the lineage again. */
  forceRefresh?: boolean;
}

const defaultSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** In-process waiters: two runs on one account share a single vendor call. */
const inflightRefreshes = new Map<string, Promise<BrokerResult<{ token: BrokerMintedToken }>>>();

interface LeaseAccess {
  leaseId: string;
  runId: string;
  runtimeId: string;
  accountId: string;
  generation: number;
}

async function leaseForCapability(db: Db, token: string): Promise<LeaseAccess | null> {
  const row = await db.one<Row>(
    `select l.id, l.run_id, l.runtime_id, l.broker_account_id, l.broker_generation,
            r.status as run_status, rt.approval_state
       from leases l
       join runs r on r.id = l.run_id
       join runtimes rt on rt.id = l.runtime_id
      where l.broker_token = $1 and l.status = 'active' and l.expires_at > now()
      limit 1`,
    [token],
  );
  if (!row) return turnForCapability(db, token);
  if (row.approval_state !== "approved") return null;
  if (!["leased", "running"].includes(String(row.run_status))) return null;
  return {
    leaseId: String(row.id),
    runId: String(row.run_id),
    runtimeId: String(row.runtime_id),
    accountId: String(row.broker_account_id ?? ""),
    generation: Number(row.broker_generation ?? 0),
  };
}

/** The running chat turn a capability was issued to, on the same terms as a run. */
async function turnForCapability(db: Db, token: string): Promise<LeaseAccess | null> {
  const row = await db.one<Row>(
    `select t.id, t.lease_id, t.runtime_id, t.broker_account_id, t.broker_generation, rt.approval_state
       from chat_turns t
       join runtimes rt on rt.id = t.runtime_id
      where t.broker_token = $1 and t.status = 'running' and t.expires_at > now()
      limit 1`,
    [token],
  );
  if (!row) return nodeTurnForCapability(db, token);
  if (row.approval_state !== "approved") return null;
  return {
    leaseId: String(row.lease_id),
    runId: String(row.id),
    runtimeId: String(row.runtime_id),
    accountId: String(row.broker_account_id ?? ""),
    generation: Number(row.broker_generation ?? 0),
  };
}

/** The running node turn (Review, Discovery) a capability was issued to, on the same terms. */
async function nodeTurnForCapability(db: Db, token: string): Promise<LeaseAccess | null> {
  const row = await db.one<Row>(
    `select t.id, t.lease_id, t.runtime_id, t.broker_account_id, t.broker_generation, rt.approval_state
       from node_turns t
       join runtimes rt on rt.id = t.runtime_id
      where t.broker_token = $1 and t.status = 'running' and t.lease_expires_at > now()
      limit 1`,
    [token],
  );
  if (!row || row.approval_state !== "approved") return null;
  return {
    leaseId: String(row.lease_id),
    runId: String(row.id),
    runtimeId: String(row.runtime_id),
    accountId: String(row.broker_account_id ?? ""),
    generation: Number(row.broker_generation ?? 0),
  };
}

async function readCachedToken(
  db: Db,
  vaultKey: string,
  account: Row,
): Promise<BrokerMintedToken | null> {
  if (!isCredentialCiphertext(account.access_ciphertext)) return null;
  const expiresAt = toIso(account.access_expires_at);
  if (!expiresAt) return null;
  const remaining = Date.parse(expiresAt) - Date.now();
  if (!Number.isFinite(remaining) || remaining <= ACCESS_TOKEN_SAFETY_MARGIN_MS) return null;
  try {
    const accessToken = await decryptHarnessCredential(vaultKey, account.access_ciphertext);
    const evidence = asEvidence(account.billing_evidence);
    return {
      accessToken,
      expiresAt,
      accountId: String(account.account_id),
      planType: typeof account.plan_type === "string" ? account.plan_type : null,
      harnessId: String(account.harness_id),
      billing: "subscription",
      billingLabel: subscriptionBillingLabel(evidence),
    };
  } catch {
    return null;
  }
}

async function acquireRefreshLease(db: Db, accountId: string, generation: number): Promise<boolean> {
  const rows = await db.rows<Row>(
    `insert into broker_refresh_leases (account_id, owner_id, generation, acquired_at, expires_at)
     values ($1,$2,$3,now(), now() + ($4 || ' seconds')::interval)
     on conflict (account_id) do update set
       owner_id = excluded.owner_id,
       generation = excluded.generation,
       acquired_at = now(),
       expires_at = excluded.expires_at
     where broker_refresh_leases.expires_at < now()
        or broker_refresh_leases.owner_id = excluded.owner_id
     returning owner_id`,
    [accountId, BROKER_OWNER_ID, generation, String(REFRESH_LEASE_SECONDS)],
  );
  return rows.length > 0;
}

async function releaseRefreshLease(db: Db, accountId: string): Promise<void> {
  await db.rows(`delete from broker_refresh_leases where account_id = $1 and owner_id = $2`, [
    accountId,
    BROKER_OWNER_ID,
  ]);
}

async function markNeedsReconnect(db: Db, accountId: string, code: string): Promise<void> {
  await db.rows(
    `update broker_accounts
        set status = 'needs_reconnect', status_reason = $2,
            access_ciphertext = null, access_expires_at = null, updated_at = now()
      where id = $1 and status <> 'revoked'`,
    [accountId, code],
  );
}

/**
 * Mint one access token for a lease.
 *
 * The capability is the only authority: it names the run, the runtime and the
 * account. A revoked runtime, a stale lease, a revoked account or a generation
 * bump all fail before any vendor call.
 */
export async function mintBrokerToken(
  db: Db,
  capability: string,
  deps: BrokerDeps = {},
): Promise<BrokerResult<{ token: BrokerMintedToken }>> {
  const token = typeof capability === "string" ? capability.trim() : "";
  if (!token || token.length > 200) {
    return { ok: false, code: "capability_invalid", error: brokerErrorMessage("capability_invalid") };
  }
  const access = await leaseForCapability(db, token);
  if (!access) {
    return { ok: false, code: "capability_invalid", error: brokerErrorMessage("capability_invalid") };
  }
  const account = await db.one<Row>(`select * from broker_accounts where id = $1`, [access.accountId]);
  return mintFor(db, access, account, deps);
}

/**
 * Mint one access token to read a configured subscription account's
 * allowance, for an approved runtime that asked over its own socket.
 *
 * Not lease-bound: reading the allowance spends nothing, and the runtime is
 * already trusted with this account's tokens for its runs. The same account
 * checks, cache and single-flight refresh as a run apply. A cached token is
 * not audited, so a runtime polling usage does not flood the audit log.
 */
export async function mintUsageToken(
  db: Db,
  runtimeId: string,
  profileId: string,
  deps: BrokerDeps = {},
): Promise<BrokerResult<{ token: BrokerMintedToken }>> {
  const runtime = await db.one<Row>(`select approval_state from runtimes where id = $1`, [runtimeId]);
  if (runtime?.approval_state !== "approved") {
    return { ok: false, code: "capability_invalid", error: brokerErrorMessage("capability_invalid") };
  }
  const account = profileId
    ? await db.one<Row>(
        `select * from broker_accounts where profile_id = $1 and status <> 'revoked' order by created_at desc limit 1`,
        [profileId],
      )
    : null;
  const access: LeaseAccess = {
    leaseId: USAGE_LEASE,
    runId: USAGE_LEASE,
    runtimeId,
    accountId: String(account?.id ?? ""),
    generation: Number(account?.generation ?? 0),
  };
  return mintFor(db, access, account, deps);
}

/** The broker-held configured accounts whose allowance a runtime may read. */
export async function brokerUsageProfiles(db: Db): Promise<Array<{ profileId: string; harnessId: string }>> {
  const rows = await db.rows<Row>(
    `select profile_id, harness_id from broker_accounts
      where profile_id is not null and status = 'active' and ciphertext is not null
      order by created_at`,
  );
  return rows.map((row) => ({ profileId: String(row.profile_id), harnessId: String(row.harness_id) }));
}

/** The lease id an allowance read is recorded under; it holds no lease. */
const USAGE_LEASE = "usage";

/** The account checks, cache and refresh every mint shares. */
async function mintFor(
  db: Db,
  access: LeaseAccess,
  account: Row | null,
  deps: BrokerDeps,
): Promise<BrokerResult<{ token: BrokerMintedToken }>> {
  if (!account) {
    return { ok: false, code: "account_missing", error: brokerErrorMessage("account_missing") };
  }
  if (account.status === "revoked" || !account.ciphertext) {
    return { ok: false, code: "account_revoked", error: brokerErrorMessage("account_revoked") };
  }
  if (Number(account.generation ?? 0) !== access.generation) {
    return { ok: false, code: "capability_invalid", error: brokerErrorMessage("capability_invalid") };
  }
  if (account.status === "needs_reconnect") {
    return {
      ok: false,
      code: "account_needs_reconnect",
      error: `${reconnectReasonLabel(
        typeof account.status_reason === "string" ? account.status_reason : null,
      )} ${reconnectInstruction(account.harness_id as SubscriptionHarnessId)}`,
    };
  }

  const vault = await openBrokerVaultKey(db, deps.env ?? process.env);
  if (!vault.ok) return vault;

  const cached = deps.forceRefresh ? null : await readCachedToken(db, vault.vaultKey, account);
  if (cached) {
    await db.rows(`update broker_accounts set last_mint_at = now() where id = $1`, [account.id]);
    await recordMint(db, access, account, "cached");
    return { ok: true, token: cached };
  }

  const existing = inflightRefreshes.get(String(account.id));
  if (existing) {
    const shared = await existing;
    if (shared.ok) await recordMint(db, access, account, "waited");
    return shared;
  }

  const pending = refreshAndMint(db, access, account, vault.vaultKey, deps);
  inflightRefreshes.set(String(account.id), pending);
  try {
    const result = await pending;
    if (result.ok) await recordMint(db, access, account, "refreshed");
    return result;
  } finally {
    inflightRefreshes.delete(String(account.id));
  }
}

async function recordMint(
  db: Db,
  access: LeaseAccess,
  account: Row,
  outcome: "cached" | "refreshed" | "waited",
): Promise<void> {
  if (access.leaseId === USAGE_LEASE && outcome !== "refreshed") return;
  await recordAudit(db, {
    action: "broker.mint",
    subjectKind: "broker",
    subjectId: String(account.id),
    subjectLabel: `${subscriptionHarnessName(account.harness_id as SubscriptionHarnessId)} · ${account.display_name ?? ""}`,
    detail: {
      runId: access.runId,
      runtimeId: access.runtimeId,
      leaseId: access.leaseId,
      harnessId: account.harness_id,
      accountId: account.account_id,
      outcome,
    },
  });
}

async function refreshAndMint(
  db: Db,
  access: LeaseAccess,
  account: Row,
  vaultKey: string,
  deps: BrokerDeps,
): Promise<BrokerResult<{ token: BrokerMintedToken }>> {
  const sleep = deps.sleep ?? defaultSleep;
  const waitMs = deps.waitMs ?? 7_000;
  const deadline = Date.now() + waitMs;
  const accountId = String(account.id);
  const generation = Number(account.generation ?? 0);

  while (!(await acquireRefreshLease(db, accountId, generation))) {
    // Another refresher is spending the lineage. Wait for its token instead of
    // sending the same refresh token and racing it.
    const current = await db.one<Row>(`select * from broker_accounts where id = $1`, [accountId]);
    if (current && !deps.forceRefresh) {
      const cached = await readCachedToken(db, vaultKey, current);
      if (cached) return { ok: true, token: cached };
    }
    if (Date.now() >= deadline) {
      return {
        ok: false,
        code: "broker_unavailable",
        error: "Another process is refreshing this subscription account; the broker asked this run to wait rather than race it.",
      };
    }
    await sleep(150);
  }

  try {
    // Re-read under the lease: another refresher may have committed while we
    // waited, and a crash may have left an in-flight attempt behind.
    const latest = await db.one<Row>(`select * from broker_accounts where id = $1`, [accountId]);
    if (!latest || latest.status === "revoked" || !latest.ciphertext) {
      return { ok: false, code: "account_revoked", error: brokerErrorMessage("account_revoked") };
    }
    if (latest.status === "needs_reconnect") {
      return {
        ok: false,
        code: "account_needs_reconnect",
        error: reconnectReasonLabel(typeof latest.status_reason === "string" ? latest.status_reason : null),
      };
    }
    const cached = deps.forceRefresh ? null : await readCachedToken(db, vaultKey, latest);
    if (cached) return { ok: true, token: cached };

    const stale = await db.one<Row>(
      `select * from broker_refresh_attempts
        where account_id = $1 and outcome = 'in_flight'
        order by started_at desc limit 1`,
      [accountId],
    );
    if (stale) {
      // A previous refresher died between asking the vendor and persisting the
      // rotated token. The new token may be gone; replaying the old one is the
      // exact reuse the vendor punishes. Stop and ask for a reconnect.
      await db.rows(
        `update broker_refresh_attempts set outcome = 'abandoned', committed_at = now(), error_code = 'crash_during_refresh'
          where id = $1`,
        [stale.id],
      );
      await markNeedsReconnect(db, accountId, "crash_during_refresh");
      return {
        ok: false,
        code: "account_needs_reconnect",
        error: `${reconnectReasonLabel("crash_during_refresh")} ${reconnectInstruction(
          latest.harness_id as SubscriptionHarnessId,
        )}`,
      };
    }

    let refreshToken: string;
    try {
      refreshToken = await decryptHarnessCredential(vaultKey, latest.ciphertext as CredentialCiphertext);
    } catch {
      return {
        ok: false,
        code: "vault_unavailable",
        error: "The broker could not decrypt the account's refresh token with the sealed vault key. Seal the vault key again in Settings.",
      };
    }

    const attemptId = newId("brtry");
    await db.rows(
      `insert into broker_refresh_attempts (id, account_id, owner_id, generation_before, outcome)
       values ($1,$2,$3,$4,'in_flight')`,
      [attemptId, accountId, BROKER_OWNER_ID, Number(latest.generation ?? 1)],
    );

    try {
      const exchanged = await exchangeRefreshToken({
        tokenEndpoint: String(latest.token_endpoint),
        clientId: String(latest.client_id),
        scope: typeof latest.oauth_scope === "string" ? latest.oauth_scope : null,
        refreshToken,
        identity: brokerProviderDefaults(String(latest.harness_id))?.identity,
        ...(deps.fetchImpl ? { fetchImpl: deps.fetchImpl } : {}),
        ...(deps.timeoutMs ? { timeoutMs: deps.timeoutMs } : {}),
      });
      const ttlMs = (exchanged.expiresInSeconds ?? DEFAULT_ACCESS_TOKEN_TTL_MS / 1000) * 1000;
      const expiresAt = new Date(Date.now() + ttlMs).toISOString();
      const rotatedRefresh = exchanged.refreshToken ?? refreshToken;
      const [refreshCiphertext, accessCiphertext] = await Promise.all([
        encryptHarnessCredential(vaultKey, rotatedRefresh),
        encryptHarnessCredential(vaultKey, exchanged.accessToken),
      ]);
      await db.tx(async (inner) => {
        await inner.rows(
          `update broker_accounts
              set ciphertext = $2::jsonb,
                  access_ciphertext = $3::jsonb,
                  access_expires_at = $4::timestamptz,
                  last_refresh_at = now(),
                  last_mint_at = now(),
                  plan_type = coalesce($5, plan_type),
                  status = 'active',
                  status_reason = null,
                  updated_at = now()
            where id = $1 and status <> 'revoked'`,
          [
            accountId,
            JSON.stringify(refreshCiphertext),
            JSON.stringify(accessCiphertext),
            expiresAt,
            exchanged.planType,
          ],
        );
        await inner.rows(
          `update broker_refresh_attempts
              set outcome = 'rotated', committed_at = now(), generation_after = $2
            where id = $1`,
          [attemptId, Number(latest.generation ?? 1)],
        );
        await recordAudit(inner, {
          action: "broker.refresh",
          subjectKind: "broker",
          subjectId: accountId,
          subjectLabel: `${subscriptionHarnessName(latest.harness_id as SubscriptionHarnessId)} · ${latest.display_name ?? ""}`,
          detail: {
            harnessId: latest.harness_id,
            accountId: latest.account_id,
            runId: access.runId,
            runtimeId: access.runtimeId,
            rotated: Boolean(exchanged.refreshToken),
          },
        });
      });
      return {
        ok: true,
        token: {
          accessToken: exchanged.accessToken,
          expiresAt,
          accountId: String(latest.account_id),
          planType: exchanged.planType ?? (typeof latest.plan_type === "string" ? latest.plan_type : null),
          harnessId: latest.harness_id as SubscriptionHarnessId,
          billing: "subscription",
          billingLabel: subscriptionBillingLabel(asEvidence(latest.billing_evidence)),
        },
      };
    } catch (err) {
      const vendor = err instanceof VendorRefreshError ? err : null;
      const code = vendor?.code ?? "refresh_failed";
      const detail = vendor?.message ?? "the refresh failed";
      await db.rows(
        `update broker_refresh_attempts
            set outcome = 'failed', committed_at = now(), error_code = $2, error_detail = $3, retry_safe = $4
          where id = $1`,
        [attemptId, code, detail.slice(0, 300), Boolean(vendor && !vendor.terminal)],
      );
      // A refused or failed refresh is terminal for the account per the ticket:
      // no retry storm and no silent fallback. A reconnect is the only way back.
      await markNeedsReconnect(db, accountId, code);
      return {
        ok: false,
        code: "account_needs_reconnect",
        error: `${reconnectReasonLabel(code)} ${reconnectInstruction(latest.harness_id as SubscriptionHarnessId)}`,
      };
    } finally {
      await releaseRefreshLease(db, accountId);
    }
  } finally {
    await releaseRefreshLease(db, accountId);
  }
}

/**
 * Force one account to refresh on behalf of a run.
 *
 * Kept for a control-plane health check and tests; a normal lease uses
 * `mintBrokerToken` so the run/worker is audited.
 */
export async function refreshAccountNow(
  db: Db,
  accountId: string,
  deps: BrokerDeps = {},
): Promise<BrokerResult<{ token: BrokerMintedToken }>> {
  const row = await db.one<Row>(`select * from broker_accounts where id = $1`, [accountId]);
  if (!row) return { ok: false, code: "account_missing", error: brokerErrorMessage("account_missing") };
  const vault = await openBrokerVaultKey(db, deps.env ?? process.env);
  if (!vault.ok) return vault;
  const access: LeaseAccess = {
    leaseId: "manual",
    runId: "manual",
    runtimeId: SETTINGS_ACTOR,
    accountId,
    generation: Number(row.generation ?? 0),
  };
  return refreshAndMint(db, access, row, vault.vaultKey, deps);
}

/* ------------------------------------------------------------------ */
/* Rotation                                                            */
/* ------------------------------------------------------------------ */

/**
 * Ciphertexts the native app must re-encrypt when the vault key rotates.
 *
 * The access-token cache is safe to drop; the refresh token is not. Including
 * both refresh and cached access ciphertext keeps the rotation complete.
 */
export async function listBrokerRotationSecrets(
  db: Db,
): Promise<Array<{ id: string; ciphertext: CredentialCiphertext }>> {
  const rows = await db.rows<Row>(
    `select id, ciphertext from broker_accounts
      where status <> 'revoked' and ciphertext is not null
      order by id`,
  );
  const out: Array<{ id: string; ciphertext: CredentialCiphertext }> = [];
  for (const row of rows) {
    if (isCredentialCiphertext(row.ciphertext)) out.push({ id: String(row.id), ciphertext: row.ciphertext });
  }
  return out;
}

/**
 * Swap the re-encrypted refresh tokens in the same vault rotation transaction.
 *
 * The caller has already validated that every live broker account is covered;
 * a partial set would leave a row under a key the new wrap cannot open.
 */
export async function applyBrokerRotation(
  db: Db,
  replacements: Array<{ id: string; ciphertext: CredentialCiphertext }>,
): Promise<void> {
  for (const replacement of replacements) {
    await db.rows(
      `update broker_accounts set ciphertext = $2::jsonb, access_ciphertext = null,
              access_expires_at = null, generation = generation + 1, updated_at = now()
        where id = $1 and status <> 'revoked'`,
      [replacement.id, JSON.stringify(replacement.ciphertext)],
    );
  }
  // Rotation is a new key; the sealed copy must be replaced by the caller in
  // the same settings action. Clearing it here makes a forgotten re-seal fail
  // closed (mint says "seal the vault key") instead of using a stale key.
  await db.rows(`delete from broker_vault_keys where id = $1`, [BROKER_VAULT_ROW]);
}

/** True only when a stored value is a billing choice, for route validation. */
export function isExplicitBillingMode(value: unknown): value is BillingMode {
  return isBillingMode(normalizeBillingMode(value));
}
