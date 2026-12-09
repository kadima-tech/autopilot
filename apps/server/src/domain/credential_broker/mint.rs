//! `POST /api/broker/mint`: port of `mintBrokerToken` and the mint path it
//! shares (`mintFor`, `refreshAndMint`, `exchangeRefreshToken`) in
//! `apps/plugin-host/src/domain/credential-broker.ts`.
//!
//! The capability is the only authority: it names the lease, the runtime and
//! the account, and a revoked runtime, a stale lease, a revoked account or a
//! generation bump all fail before any vendor call. The vendor refresh token
//! is single-use, so it is spent only under the account's durable refresh
//! lease, after an `in_flight` attempt is written: a crash between the
//! vendor's rotation and the persist leaves that attempt behind, and the next
//! mint asks for a reconnect instead of replaying the old token.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use autopilot_contracts::credential_broker::{
    broker_error_message, broker_provider_defaults, is_terminal_refresh_error, reconnect_instruction, reconnect_reason_label,
    subscription_harness_name, vendor_refresh_error_code, BillingEvidence, BillingMode, BrokerErrorCode, BrokerMintedToken, BrokerProviderDefaults,
    ACCESS_TOKEN_SAFETY_MARGIN_MS, DEFAULT_ACCESS_TOKEN_TTL_MS,
};
use autopilot_contracts::harness_credentials::{
    decrypt_harness_credential, encrypt_harness_credential, is_credential_ciphertext, is_sealed_box_envelope, open_sealed_vault_key,
    CredentialCiphertext, SealedBoxEnvelope,
};
use autopilot_contracts::js;
use base64::Engine;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use super::{broker_secret_key, BROKER_VAULT_ROW};
use crate::db::node_row;
use crate::domain::ids::new_id;
use crate::domain::settings_audit::{self, AuditInput, SETTINGS_ACTOR};
use crate::plugins::refresh_harness_registry;

/// Identifies this process as a refresh-lease owner; the TypeScript API has its own.
static BROKER_OWNER_ID: LazyLock<String> = LazyLock::new(|| new_id("broker_owner"));
/// A refresh lease must be renewed before the vendor budget can exceed it.
const REFRESH_LEASE_SECONDS: i64 = 30;
const VENDOR_TIMEOUT: Duration = Duration::from_millis(8_000);
const LEASE_WAIT: Duration = Duration::from_millis(7_000);
const LEASE_POLL: Duration = Duration::from_millis(150);

/// Why a mint was refused: the code the status is chosen from, and the message.
#[derive(Clone, Debug)]
pub struct MintRefusal {
    pub code: &'static str,
    pub error: String,
}

impl MintRefusal {
    fn of(code: BrokerErrorCode) -> MintRefusal {
        MintRefusal { code: code_name(code), error: broker_error_message(code, None) }
    }
    fn new(code: BrokerErrorCode, error: impl Into<String>) -> MintRefusal {
        MintRefusal { code: code_name(code), error: error.into() }
    }
}

fn code_name(code: BrokerErrorCode) -> &'static str {
    match code {
        BrokerErrorCode::BrokerUnavailable => "broker_unavailable",
        BrokerErrorCode::CapabilityInvalid => "capability_invalid",
        BrokerErrorCode::AccountMissing => "account_missing",
        BrokerErrorCode::AccountRevoked => "account_revoked",
        BrokerErrorCode::AccountNeedsReconnect => "account_needs_reconnect",
        BrokerErrorCode::LeaseLost => "lease_lost",
        BrokerErrorCode::VaultUnavailable => "vault_unavailable",
        BrokerErrorCode::RefreshFailed => "refresh_failed",
        BrokerErrorCode::NoSubscriptionAccount => "no_subscription_account",
    }
}

pub type Minted = Result<BrokerMintedToken, MintRefusal>;

/// What a capability was issued to.
#[derive(Clone)]
struct LeaseAccess {
    lease_id: String,
    run_id: String,
    runtime_id: String,
    account_id: String,
    generation: i64,
}

type Row = Map<String, Value>;

fn text(row: &Row, key: &str) -> String {
    js::to_string(row.get(key).filter(|value| !value.is_null())).unwrap_or_default()
}

fn optional_text(row: &Row, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_string)
}

/// `Number(row[key] ?? fallback)` of an integer column.
fn number(row: &Row, key: &str, fallback: i64) -> i64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_i64().unwrap_or(fallback),
        Some(Value::String(text)) => text.parse().unwrap_or(fallback),
        _ => fallback,
    }
}

async fn one(db: &PgPool, sql: &str, bind: &str) -> sqlx::Result<Option<Row>> {
    Ok(sqlx::query(sql).bind(bind).fetch_optional(db).await?.map(|row| node_row(&row)))
}

fn access_of(row: &Row, run_key: &str) -> LeaseAccess {
    LeaseAccess {
        lease_id: text(row, if run_key == "run_id" { "id" } else { "lease_id" }),
        run_id: text(row, run_key),
        runtime_id: text(row, "runtime_id"),
        account_id: text(row, "broker_account_id"),
        generation: number(row, "broker_generation", 0),
    }
}

/// The active lease, running chat turn or running node turn a capability was issued to.
async fn lease_for_capability(db: &PgPool, token: &str) -> sqlx::Result<Option<LeaseAccess>> {
    let lease = one(
        db,
        "select l.id, l.run_id, l.runtime_id, l.broker_account_id, l.broker_generation,
                r.status as run_status, rt.approval_state
           from leases l
           join runs r on r.id = l.run_id
           join runtimes rt on rt.id = l.runtime_id
          where l.broker_token = $1 and l.status = 'active' and l.expires_at > now()
          limit 1",
        token,
    )
    .await?;
    if let Some(row) = lease {
        let approved = row.get("approval_state").and_then(Value::as_str) == Some("approved");
        let live = matches!(row.get("run_status").and_then(Value::as_str), Some("leased" | "running"));
        return Ok((approved && live).then(|| access_of(&row, "run_id")));
    }
    let turn = one(
        db,
        "select t.id, t.lease_id, t.runtime_id, t.broker_account_id, t.broker_generation, rt.approval_state
           from chat_turns t
           join runtimes rt on rt.id = t.runtime_id
          where t.broker_token = $1 and t.status = 'running' and t.expires_at > now()
          limit 1",
        token,
    )
    .await?;
    let turn = match turn {
        Some(row) => Some(row),
        None => {
            one(
                db,
                "select t.id, t.lease_id, t.runtime_id, t.broker_account_id, t.broker_generation, rt.approval_state
                   from node_turns t
                   join runtimes rt on rt.id = t.runtime_id
                  where t.broker_token = $1 and t.status = 'running' and t.lease_expires_at > now()
                  limit 1",
                token,
            )
            .await?
        }
    };
    Ok(turn.filter(|row| row.get("approval_state").and_then(Value::as_str) == Some("approved")).map(|row| access_of(&row, "id")))
}

/// Mint one access token for the capability a lease carries (`mintBrokerToken`).
pub async fn mint_broker_token(db: &PgPool, capability: &str, force_refresh: bool) -> anyhow::Result<Minted> {
    let token = js::trim(capability);
    if token.is_empty() || js::length(token) > 200 {
        return Ok(Err(MintRefusal::of(BrokerErrorCode::CapabilityInvalid)));
    }
    let Some(access) = lease_for_capability(db, token).await? else {
        return Ok(Err(MintRefusal::of(BrokerErrorCode::CapabilityInvalid)));
    };
    let account = one(db, "select * from broker_accounts where id = $1", &access.account_id).await?;
    mint_for(db, access, account, force_refresh).await
}

/// The lease id an allowance read is recorded under; it holds no lease.
const USAGE_LEASE: &str = "usage";

/// A token for an approved runtime to read one account's allowance (`mintUsageToken`, a worker's `broker.token`).
pub async fn mint_usage_token(db: &PgPool, runtime_id: &str, profile_id: &str) -> anyhow::Result<Minted> {
    let approval: Option<String> = sqlx::query_scalar("select approval_state from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    if approval.as_deref() != Some("approved") {
        return Ok(Err(MintRefusal::of(BrokerErrorCode::CapabilityInvalid)));
    }
    let account = if profile_id.is_empty() {
        None
    } else {
        one(db, "select * from broker_accounts where profile_id = $1 and status <> 'revoked' order by created_at desc limit 1", profile_id).await?
    };
    let access = LeaseAccess {
        lease_id: USAGE_LEASE.into(),
        run_id: USAGE_LEASE.into(),
        runtime_id: runtime_id.into(),
        account_id: account.as_ref().map(|account| text(account, "id")).unwrap_or_default(),
        generation: account.as_ref().map_or(0, |account| number(account, "generation", 0)),
    };
    mint_for(db, access, account, false).await
}

fn needs_reconnect(reason: Option<&str>, harness_id: &str) -> MintRefusal {
    MintRefusal::new(BrokerErrorCode::AccountNeedsReconnect, format!("{} {}", reconnect_reason_label(reason), reconnect_instruction(harness_id)))
}

/// The install vault key, opened in memory from its copy sealed to the broker.
async fn open_broker_vault_key(db: &PgPool) -> sqlx::Result<Result<String, MintRefusal>> {
    let Some(secret) = broker_secret_key() else { return Ok(Err(MintRefusal::of(BrokerErrorCode::BrokerUnavailable))) };
    let envelope: Option<Value> =
        sqlx::query_scalar("select envelope from broker_vault_keys where id = $1").bind(BROKER_VAULT_ROW).fetch_optional(db).await?;
    let Some(envelope) = envelope.filter(is_sealed_box_envelope) else {
        return Ok(Err(MintRefusal::new(
            BrokerErrorCode::VaultUnavailable,
            "The broker has no sealed vault key. Seal it from the native app before minting.",
        )));
    };
    let opened = serde_json::from_value::<SealedBoxEnvelope>(envelope).ok().and_then(|envelope| open_sealed_vault_key(&envelope, &secret).ok());
    Ok(opened.ok_or_else(|| {
        MintRefusal::new(
            BrokerErrorCode::VaultUnavailable,
            "The broker could not open the sealed vault key; the broker key changed or the vault was rotated. Seal it again.",
        )
    }))
}

fn evidence(account: &Row) -> BillingEvidence {
    if account.get("billing_evidence").and_then(Value::as_str) == Some("recorded") {
        BillingEvidence::Recorded
    } else {
        BillingEvidence::Unverified
    }
}

fn ciphertext(value: Option<&Value>) -> Option<CredentialCiphertext> {
    value.filter(|value| is_credential_ciphertext(value)).and_then(|value| serde_json::from_value(value.clone()).ok())
}

/// The cached access token while it is good for longer than the safety margin.
fn read_cached_token(vault_key: &str, account: &Row) -> Option<BrokerMintedToken> {
    let sealed = ciphertext(account.get("access_ciphertext"))?;
    let expires_at = optional_text(account, "access_expires_at")?;
    let remaining = js::parse_date_ms(&expires_at)? - js::now_ms();
    if !remaining.is_finite() || remaining <= ACCESS_TOKEN_SAFETY_MARGIN_MS as f64 {
        return None;
    }
    let access_token = decrypt_harness_credential(vault_key, &sealed).ok()?;
    Some(BrokerMintedToken {
        access_token,
        expires_at,
        account_id: text(account, "account_id"),
        plan_type: optional_text(account, "plan_type"),
        harness_id: text(account, "harness_id"),
        billing: BillingMode::Subscription,
        billing_label: evidence(account).subscription_label().to_string(),
    })
}

type SharedMint = Shared<BoxFuture<'static, Result<Minted, Arc<anyhow::Error>>>>;

/// In-process waiters: two runs on one account share a single vendor call.
static INFLIGHT: LazyLock<Mutex<HashMap<String, SharedMint>>> = LazyLock::new(Default::default);

/// The account checks, cache and refresh every lease mint shares (`mintFor`).
async fn mint_for(db: &PgPool, access: LeaseAccess, account: Option<Row>, force_refresh: bool) -> anyhow::Result<Minted> {
    let Some(account) = account else { return Ok(Err(MintRefusal::of(BrokerErrorCode::AccountMissing))) };
    let status = account.get("status").and_then(Value::as_str);
    if status == Some("revoked") || account.get("ciphertext").is_none_or(Value::is_null) {
        return Ok(Err(MintRefusal::of(BrokerErrorCode::AccountRevoked)));
    }
    if number(&account, "generation", 0) != access.generation {
        return Ok(Err(MintRefusal::of(BrokerErrorCode::CapabilityInvalid)));
    }
    if status == Some("needs_reconnect") {
        return Ok(Err(needs_reconnect(account.get("status_reason").and_then(Value::as_str), &text(&account, "harness_id"))));
    }
    let vault_key = match open_broker_vault_key(db).await? {
        Ok(key) => key,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let account_id = text(&account, "id");
    if !force_refresh {
        if let Some(cached) = read_cached_token(&vault_key, &account) {
            sqlx::query("update broker_accounts set last_mint_at = now() where id = $1").bind(&account_id).execute(db).await?;
            record_mint(db, &access, &account, "cached").await?;
            return Ok(Ok(cached));
        }
    }

    let (pending, waited) = {
        let mut inflight = INFLIGHT.lock().expect("the in-flight refreshes are not poisoned");
        match inflight.get(&account_id) {
            Some(existing) => (existing.clone(), true),
            None => {
                let (db, access, account) = (db.clone(), access.clone(), account.clone());
                let refresh: BoxFuture<'static, _> =
                    async move { refresh_and_mint(&db, &access, &account, &vault_key, force_refresh).await.map_err(Arc::new) }.boxed();
                let shared = refresh.shared();
                inflight.insert(account_id.clone(), shared.clone());
                (shared, false)
            }
        }
    };
    let result = pending.await;
    if !waited {
        INFLIGHT.lock().expect("the in-flight refreshes are not poisoned").remove(&account_id);
    }
    let minted = result.map_err(|err| anyhow::anyhow!("{err:#}"))?;
    if minted.is_ok() {
        record_mint(db, &access, &account, if waited { "waited" } else { "refreshed" }).await?;
    }
    Ok(minted)
}

fn account_label(account: &Row) -> String {
    format!("{} · {}", subscription_harness_name(&text(account, "harness_id")), text(account, "display_name"))
}

/// Which run and worker asked for which account, never the token.
async fn record_mint(db: &PgPool, access: &LeaseAccess, account: &Row, outcome: &str) -> sqlx::Result<()> {
    settings_audit::record(
        db,
        AuditInput {
            action: "broker.mint",
            subject_kind: "broker",
            subject_id: &text(account, "id"),
            subject_label: &account_label(account),
            actor_id: SETTINGS_ACTOR,
            detail: json!({
                "runId": access.run_id,
                "runtimeId": access.runtime_id,
                "leaseId": access.lease_id,
                "harnessId": account.get("harness_id"),
                "accountId": account.get("account_id"),
                "outcome": outcome,
            }),
        },
    )
    .await
}

async fn acquire_refresh_lease(db: &PgPool, account_id: &str, generation: i64) -> sqlx::Result<bool> {
    let owner: Option<String> = sqlx::query_scalar(
        "insert into broker_refresh_leases (account_id, owner_id, generation, acquired_at, expires_at)
         values ($1,$2,$3,now(), now() + ($4 || ' seconds')::interval)
         on conflict (account_id) do update set
           owner_id = excluded.owner_id,
           generation = excluded.generation,
           acquired_at = now(),
           expires_at = excluded.expires_at
         where broker_refresh_leases.expires_at < now()
            or broker_refresh_leases.owner_id = excluded.owner_id
         returning owner_id",
    )
    .bind(account_id)
    .bind(BROKER_OWNER_ID.as_str())
    .bind(generation as i32)
    .bind(REFRESH_LEASE_SECONDS.to_string())
    .fetch_optional(db)
    .await?;
    Ok(owner.is_some())
}

async fn release_refresh_lease(db: &PgPool, account_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from broker_refresh_leases where account_id = $1 and owner_id = $2")
        .bind(account_id)
        .bind(BROKER_OWNER_ID.as_str())
        .execute(db)
        .await?;
    Ok(())
}

async fn mark_needs_reconnect(db: &PgPool, account_id: &str, code: &str) -> sqlx::Result<()> {
    sqlx::query(
        "update broker_accounts
            set status = 'needs_reconnect', status_reason = $2,
                access_ciphertext = null, access_expires_at = null, updated_at = now()
          where id = $1 and status <> 'revoked'",
    )
    .bind(account_id)
    .bind(code)
    .execute(db)
    .await?;
    Ok(())
}

async fn refresh_and_mint(db: &PgPool, access: &LeaseAccess, account: &Row, vault_key: &str, force_refresh: bool) -> anyhow::Result<Minted> {
    let deadline = Instant::now() + LEASE_WAIT;
    let account_id = text(account, "id");
    let generation = number(account, "generation", 0);
    while !acquire_refresh_lease(db, &account_id, generation).await? {
        // Another refresher is spending the lineage: wait for its token rather than race it.
        let current = one(db, "select * from broker_accounts where id = $1", &account_id).await?;
        if let Some(cached) = current.filter(|_| !force_refresh).and_then(|current| read_cached_token(vault_key, &current)) {
            return Ok(Ok(cached));
        }
        if Instant::now() >= deadline {
            return Ok(Err(MintRefusal::new(
                BrokerErrorCode::BrokerUnavailable,
                "Another process is refreshing this subscription account; the broker asked this run to wait rather than race it.",
            )));
        }
        tokio::time::sleep(LEASE_POLL).await;
    }
    let result = refresh_under_lease(db, access, &account_id, vault_key, force_refresh).await;
    release_refresh_lease(db, &account_id).await?;
    result
}

async fn refresh_under_lease(db: &PgPool, access: &LeaseAccess, account_id: &str, vault_key: &str, force_refresh: bool) -> anyhow::Result<Minted> {
    // Re-read under the lease: another refresher may have committed while this one waited.
    let latest = one(db, "select * from broker_accounts where id = $1", account_id).await?;
    let Some(latest) = latest.filter(|row| row.get("status").and_then(Value::as_str) != Some("revoked") && !row.get("ciphertext").is_none_or(Value::is_null)) else {
        return Ok(Err(MintRefusal::of(BrokerErrorCode::AccountRevoked)));
    };
    let harness_id = text(&latest, "harness_id");
    if latest.get("status").and_then(Value::as_str) == Some("needs_reconnect") {
        let reason = latest.get("status_reason").and_then(Value::as_str);
        return Ok(Err(MintRefusal::new(BrokerErrorCode::AccountNeedsReconnect, reconnect_reason_label(reason))));
    }
    if !force_refresh {
        if let Some(cached) = read_cached_token(vault_key, &latest) {
            return Ok(Ok(cached));
        }
    }

    let stale: Option<String> = sqlx::query_scalar(
        "select id from broker_refresh_attempts
          where account_id = $1 and outcome = 'in_flight'
          order by started_at desc limit 1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await?;
    if let Some(stale) = stale {
        // A refresher died between asking the vendor and persisting the rotated token.
        sqlx::query("update broker_refresh_attempts set outcome = 'abandoned', committed_at = now(), error_code = 'crash_during_refresh' where id = $1")
            .bind(&stale)
            .execute(db)
            .await?;
        mark_needs_reconnect(db, account_id, "crash_during_refresh").await?;
        return Ok(Err(needs_reconnect(Some("crash_during_refresh"), &harness_id)));
    }

    let Some(refresh_token) = ciphertext(latest.get("ciphertext")).and_then(|sealed| decrypt_harness_credential(vault_key, &sealed).ok()) else {
        return Ok(Err(MintRefusal::new(
            BrokerErrorCode::VaultUnavailable,
            "The broker could not decrypt the account's refresh token with the sealed vault key. Seal the vault key again in Settings.",
        )));
    };

    let generation_before = number(&latest, "generation", 1);
    let attempt_id = new_id("brtry");
    sqlx::query(
        "insert into broker_refresh_attempts (id, account_id, owner_id, generation_before, outcome)
         values ($1,$2,$3,$4,'in_flight')",
    )
    .bind(&attempt_id)
    .bind(account_id)
    .bind(BROKER_OWNER_ID.as_str())
    .bind(generation_before as i32)
    .execute(db)
    .await?;

    refresh_harness_registry(db).await?;
    let exchange = RefreshExchange {
        token_endpoint: text(&latest, "token_endpoint"),
        client_id: text(&latest, "client_id"),
        scope: optional_text(&latest, "oauth_scope"),
        refresh_token: refresh_token.clone(),
        identity: broker_provider_defaults(&harness_id).and_then(|defaults: BrokerProviderDefaults| defaults.identity),
    };
    let persisted = match exchange_refresh_token(&exchange).await {
        Ok(exchanged) => persist_refresh(db, access, &latest, &attempt_id, generation_before, vault_key, refresh_token, exchanged).await.map_err(|_| VendorRefusal {
            code: "refresh_failed".into(),
            message: "the refresh failed".into(),
            terminal: true,
        }),
        Err(vendor) => Err(vendor),
    };
    match persisted {
        Ok(token) => Ok(Ok(token)),
        Err(vendor) => {
            sqlx::query(
                "update broker_refresh_attempts
                    set outcome = 'failed', committed_at = now(), error_code = $2, error_detail = $3, retry_safe = $4
                  where id = $1",
            )
            .bind(&attempt_id)
            .bind(&vendor.code)
            .bind(js::slice(&vendor.message, 0, 300))
            .bind(!vendor.terminal)
            .execute(db)
            .await?;
            // A refused or failed refresh is terminal for the account: no retry storm, no silent fallback.
            mark_needs_reconnect(db, account_id, &vendor.code).await?;
            Ok(Err(needs_reconnect(Some(&vendor.code), &harness_id)))
        }
    }
}

/// Store the rotated refresh token and the new access token, and record the refresh.
#[allow(clippy::too_many_arguments)]
async fn persist_refresh(
    db: &PgPool,
    access: &LeaseAccess,
    latest: &Row,
    attempt_id: &str,
    generation_before: i64,
    vault_key: &str,
    refresh_token: String,
    exchanged: Exchanged,
) -> anyhow::Result<BrokerMintedToken> {
    let account_id = text(latest, "id");
    let ttl_ms = exchanged.expires_in_seconds.map_or(DEFAULT_ACCESS_TOKEN_TTL_MS as f64, |seconds| seconds as f64 * 1000.0);
    let expires_at = js::iso_from_ms(js::now_ms() + ttl_ms);
    let rotated = exchanged.refresh_token.clone().unwrap_or(refresh_token);
    let refresh_sealed = encrypt_harness_credential(vault_key, &rotated, None).map_err(anyhow::Error::msg)?;
    let access_sealed = encrypt_harness_credential(vault_key, &exchanged.access_token, None).map_err(anyhow::Error::msg)?;
    let mut tx = db.begin().await?;
    sqlx::query(
        "update broker_accounts
            set ciphertext = $2,
                access_ciphertext = $3,
                access_expires_at = $4::timestamptz,
                last_refresh_at = now(),
                last_mint_at = now(),
                plan_type = coalesce($5, plan_type),
                status = 'active',
                status_reason = null,
                updated_at = now()
          where id = $1 and status <> 'revoked'",
    )
    .bind(&account_id)
    .bind(serde_json::to_value(&refresh_sealed)?)
    .bind(serde_json::to_value(&access_sealed)?)
    .bind(&expires_at)
    .bind(&exchanged.plan_type)
    .execute(&mut *tx)
    .await?;
    sqlx::query("update broker_refresh_attempts set outcome = 'rotated', committed_at = now(), generation_after = $2 where id = $1")
        .bind(attempt_id)
        .bind(generation_before as i32)
        .execute(&mut *tx)
        .await?;
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: "broker.refresh",
            subject_kind: "broker",
            subject_id: &account_id,
            subject_label: &account_label(latest),
            actor_id: SETTINGS_ACTOR,
            detail: json!({
                "harnessId": latest.get("harness_id"),
                "accountId": latest.get("account_id"),
                "runId": access.run_id,
                "runtimeId": access.runtime_id,
                "rotated": exchanged.refresh_token.is_some(),
            }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(BrokerMintedToken {
        access_token: exchanged.access_token,
        expires_at,
        account_id: text(latest, "account_id"),
        plan_type: exchanged.plan_type.or_else(|| optional_text(latest, "plan_type")),
        harness_id: text(latest, "harness_id"),
        billing: BillingMode::Subscription,
        billing_label: evidence(latest).subscription_label().to_string(),
    })
}

struct RefreshExchange {
    token_endpoint: String,
    client_id: String,
    scope: Option<String>,
    refresh_token: String,
    identity: Option<autopilot_contracts::harnesses::HarnessBrokerIdentity>,
}

struct Exchanged {
    access_token: String,
    refresh_token: Option<String>,
    expires_in_seconds: Option<i64>,
    plan_type: Option<String>,
}

/// A refresh the vendor refused or that never reached it (`VendorRefreshError`).
struct VendorRefusal {
    code: String,
    message: String,
    terminal: bool,
}

/// The claims of a JWT, as `Buffer.from(…, "base64url")` reads its payload.
fn jwt_claims(token: Option<&str>) -> Map<String, Value> {
    let Some(payload) = token.filter(|token| token.contains('.')).and_then(|token| token.split('.').nth(1)) else { return Map::new() };
    let normalized: String = payload.trim_end_matches('=').chars().map(|c| match c {
        '+' => '-',
        '/' => '_',
        other => other,
    }).collect();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(normalized).unwrap_or_default();
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(claims)) => claims,
        _ => Map::new(),
    }
}

/// The account and plan an id token names, from the claim the harness's definition points at.
fn plan_from_id_token(id_token: Option<&str>, identity: Option<&autopilot_contracts::harnesses::HarnessBrokerIdentity>) -> Option<String> {
    let identity = identity?;
    let claims = jwt_claims(id_token);
    claims.get(&identity.claim)?.as_object()?.get(&identity.plan_type)?.as_str().map(str::to_string)
}

/// One OAuth `refresh_token` grant: the only place a refresh token is sent to a
/// vendor. Neither the request nor the response body is ever logged.
async fn exchange_refresh_token(input: &RefreshExchange) -> Result<Exchanged, VendorRefusal> {
    let form = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("grant_type", "refresh_token").append_pair("refresh_token", &input.refresh_token).append_pair("client_id", &input.client_id);
        if let Some(scope) = input.scope.as_deref().filter(|scope| !scope.is_empty()) {
            form.append_pair("scope", scope);
        }
        form.finish()
    };
    let sent = crate::http::client()
        .post(&input.token_endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form)
        .timeout(VENDOR_TIMEOUT)
        .send()
        .await;
    let unreachable = |timeout: bool| VendorRefusal {
        code: "refresh_rejected".into(),
        message: format!("the vendor token endpoint could not be reached{}", if timeout { " before the broker budget" } else { "" }),
        terminal: false,
    };
    let response = sent.map_err(|err| unreachable(err.is_timeout()))?;
    let status = response.status();
    let body_text = response.text().await.map_err(|err| unreachable(err.is_timeout()))?;
    let body: Value = if body_text.is_empty() { Value::Null } else { serde_json::from_str(&body_text).unwrap_or(Value::Null) };
    if !status.is_success() {
        let code = vendor_refresh_error_code(&body);
        let terminal = is_terminal_refresh_error(Some(&code)) || status.as_u16() == 400 || status.as_u16() == 401;
        return Err(VendorRefusal { message: format!("the vendor refused the refresh ({code})"), code, terminal });
    }
    let record = body.as_object().cloned().unwrap_or_default();
    let access_token = record.get("access_token").and_then(Value::as_str).unwrap_or_default().to_string();
    if access_token.is_empty() {
        return Err(VendorRefusal { code: "refresh_rejected".into(), message: "the vendor returned no access token".into(), terminal: false });
    }
    let expires_in = js::to_number(record.get("expires_in"));
    Ok(Exchanged {
        access_token,
        refresh_token: record.get("refresh_token").and_then(Value::as_str).filter(|token| !token.is_empty()).map(str::to_string),
        expires_in_seconds: (expires_in.is_finite() && expires_in > 0.0).then(|| expires_in.floor() as i64),
        plan_type: plan_from_id_token(record.get("id_token").and_then(Value::as_str), input.identity.as_ref()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::harnesses::HarnessBrokerIdentity;

    #[test]
    fn the_plan_is_read_from_the_claim_the_harness_names() {
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"https://api.openai.com/auth":{"chatgpt_plan_type":"pro"}}"#);
        let identity = HarnessBrokerIdentity { claim: "https://api.openai.com/auth".into(), account_id: "chatgpt_account_id".into(), plan_type: "chatgpt_plan_type".into() };
        assert_eq!(plan_from_id_token(Some(&format!("h.{claims}.s")), Some(&identity)).as_deref(), Some("pro"));
        assert_eq!(plan_from_id_token(Some("not-a-jwt"), Some(&identity)), None);
        assert_eq!(plan_from_id_token(Some(&format!("h.{claims}.s")), None), None);
    }

    #[test]
    fn expires_in_reads_as_number_does() {
        assert_eq!(js::to_number(Some(&json!("3600"))), 3600.0);
        assert_eq!(js::to_number(Some(&json!(null))), 0.0);
        assert!(js::to_number(Some(&json!("soon"))).is_nan());
        assert!(js::to_number(None).is_nan());
    }
}
