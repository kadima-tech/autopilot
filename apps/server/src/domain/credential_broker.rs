//! The credential broker: the Settings read (accounts, each subscription
//! harness's readiness and the broker's public key), connecting,
//! reconnecting and revoking an account, recording live billing evidence,
//! sealing the vault key to the broker, swapping its tokens in a vault
//! rotation, and minting (`POST /api/broker/mint`): a lease's capability is
//! checked, and the vendor's single-use refresh token is spent under a
//! durable refresh lease with crash recovery and the access-token cache.
//! Never a refresh token or ciphertext in an answer. The TypeScript API keeps
//! its copy of the mint path (`mintFor` in `credential-broker.ts`) for
//! `mintUsageToken`, which its worker hub calls over a runtime's socket, and
//! its billing resolution for the chat turns and grants it still builds; both
//! share these rows and the refresh lease, so the two processes never spend
//! one lineage at once. A workstream grant built here resolves its billing
//! and mint capability with `resolve_billing` and `issue_broker_capability`
//! (`resolveBilling`, `issueBrokerCapability`).

use autopilot_contracts::credential_broker::{
    broker_provider_defaults, is_subscription_harness, reconnect_instruction, reconnect_reason_label, subscription_harness_name,
    subscription_harnesses, BillingEvidence, BillingMode, BrokerAccountStatus, BrokerAccountView, BrokerHarnessView, BrokerSettingsView,
};
use autopilot_contracts::harness_credentials::{is_credential_ciphertext, is_sealed_box_envelope, sealed_box_public_key_for, CredentialCiphertext};
use autopilot_contracts::js;
use indexmap::IndexMap;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::auth;
use crate::db::{iso, iso_opt};
use crate::domain::ids::new_id;
use crate::domain::settings_audit::{self, AuditInput, SETTINGS_ACTOR};
use crate::domain::vault::INSTALL_VAULT_ID;
use crate::plugins::refresh_harness_registry;
use crate::profile_scope::current;

mod mint;
pub use mint::{mint_broker_token, mint_usage_token, MintRefusal, Minted};

/// The single sealed vault-key row.
const BROKER_VAULT_ROW: &str = "broker_install";

const ACCOUNT_COLUMNS: &str = "id, profile_id, harness_id, display_name, account_id, plan_type, status, status_reason, billing_evidence,
    access_expires_at, last_refresh_at, last_mint_at, revoked_at, created_at, updated_at";

/// The X25519 secret that opens the sealed vault key: `AUTOPILOT_BROKER_SECRET_KEY`
/// (or `_FILE`) as a 32-byte base64url key, never a database column.
fn broker_secret_key() -> Option<String> {
    let secret = auth::secret(&|name| std::env::var(name).ok(), "AUTOPILOT_BROKER_SECRET_KEY").ok().flatten()?;
    let shaped = secret.len() == 43 && secret.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    shaped.then_some(secret)
}

/// The broker's public key, or `None` when the install has not configured a broker.
fn broker_public_key() -> Option<String> {
    sealed_box_public_key_for(&broker_secret_key()?).ok()
}

fn account_view(row: &PgRow) -> sqlx::Result<BrokerAccountView> {
    let harness_id: String = row.try_get("harness_id")?;
    let status = match row.try_get::<Option<String>, _>("status")?.as_deref() {
        Some("needs_reconnect") => BrokerAccountStatus::NeedsReconnect,
        Some("revoked") => BrokerAccountStatus::Revoked,
        _ => BrokerAccountStatus::Active,
    };
    let evidence =
        if row.try_get::<Option<String>, _>("billing_evidence")?.as_deref() == Some("recorded") { BillingEvidence::Recorded } else { BillingEvidence::Unverified };
    let reason: Option<String> = row.try_get("status_reason")?;
    let display_name = row.try_get::<Option<String>, _>("display_name")?.filter(|name| !js::trim(name).is_empty());
    Ok(BrokerAccountView {
        id: row.try_get("id")?,
        profile_id: row.try_get::<Option<String>, _>("profile_id")?.filter(|id| !id.is_empty()),
        harness_name: subscription_harness_name(&harness_id),
        display_name: display_name.unwrap_or_else(|| subscription_harness_name(&harness_id)),
        harness_id,
        account_id: row.try_get::<Option<String>, _>("account_id")?.unwrap_or_default(),
        plan_type: row.try_get("plan_type")?,
        reconnect_reason: (status == BrokerAccountStatus::NeedsReconnect).then(|| reconnect_reason_label(reason.as_deref()).to_string()),
        status,
        status_reason: reason,
        billing_evidence: evidence,
        billing_label: evidence.subscription_label().to_string(),
        access_token_expires_at: iso_opt(row.try_get("access_expires_at")?),
        last_refresh_at: iso_opt(row.try_get("last_refresh_at")?),
        last_mint_at: iso_opt(row.try_get("last_mint_at")?),
        revoked_at: iso_opt(row.try_get("revoked_at")?),
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
    })
}

async fn account_row(db: impl sqlx::PgExecutor<'_>, id: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query(&format!("select {ACCOUNT_COLUMNS} from broker_accounts where id = $1")).bind(id).fetch_optional(db).await
}

fn action_for(account: Option<&BrokerAccountView>) -> Option<String> {
    match account {
        None => Some("Connect a subscription account".to_string()),
        Some(account) => match account.status {
            BrokerAccountStatus::Active => None,
            BrokerAccountStatus::Revoked => Some("Connect a new subscription account".to_string()),
            BrokerAccountStatus::NeedsReconnect => Some(reconnect_instruction(&account.harness_id)),
        },
    }
}

/// The Settings read: metadata only, no ciphertext and no token.
pub async fn settings(db: &PgPool) -> anyhow::Result<BrokerSettingsView> {
    refresh_harness_registry(db).await?;
    let public_key = broker_public_key();
    let accounts = sqlx::query(&format!("select {ACCOUNT_COLUMNS} from broker_accounts where owner_profile_id = $1 order by harness_id, created_at, id"))
        .bind(current())
        .fetch_all(db)
        .await?
        .iter()
        .map(account_view)
        .collect::<sqlx::Result<Vec<_>>>()?;
    let sealed: Option<Value> =
        sqlx::query_scalar("select envelope from broker_vault_keys where id = $1").bind(BROKER_VAULT_ROW).fetch_optional(db).await?;
    let harnesses = subscription_harnesses()
        .into_iter()
        .map(|harness_id| {
            let candidates: Vec<&BrokerAccountView> = accounts.iter().filter(|account| account.harness_id == harness_id).collect();
            let account = candidates
                .iter()
                .find(|candidate| candidate.status == BrokerAccountStatus::Active)
                .or_else(|| candidates.iter().find(|candidate| candidate.status == BrokerAccountStatus::NeedsReconnect))
                .or_else(|| candidates.first())
                .map(|account| (*account).clone());
            BrokerHarnessView {
                harness_name: subscription_harness_name(&harness_id),
                harness_id,
                billing_label: account.as_ref().map_or_else(|| BillingMode::Credits.label().to_string(), |account| account.billing_label.clone()),
                action: action_for(account.as_ref()),
                account,
            }
        })
        .collect();
    Ok(BrokerSettingsView {
        available: public_key.is_some(),
        detail: public_key
            .is_none()
            .then(|| "Set AUTOPILOT_BROKER_SECRET_KEY (or _FILE) in the API environment to start the credential broker.".to_string()),
        public_key,
        vault_key_sealed: sealed.as_ref().is_some_and(is_sealed_box_envelope),
        accounts,
        harnesses,
    })
}

/// One account as the connect and reconnect requests give it; any field may be malformed.
pub struct SaveAccountInput {
    pub harness_id: Value,
    pub display_name: Value,
    pub account_id: Value,
    pub plan_type: Value,
    /// The profile this account is added as (Add account creates it first).
    pub profile_id: Value,
    pub ciphertext: Value,
    pub token_endpoint: Value,
    pub client_id: Value,
    pub oauth_scope: Value,
}

/// A request string trimmed and cut to `max` UTF-16 units; anything else is empty.
fn text(value: &Value, max: usize) -> String {
    value.as_str().map(|text| js::truncate(js::trim(text), max)).unwrap_or_default()
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The old lineage is gone: a stale lease must not refresh behind the new one, and in-flight attempts stop being in flight.
async fn end_refresh_lineage(tx: &mut PgConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query("update broker_refresh_attempts set outcome = 'abandoned', committed_at = now() where account_id = $1 and outcome = 'in_flight'")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from broker_refresh_leases where account_id = $1").bind(id).execute(&mut *tx).await?;
    Ok(())
}

/// Store one subscription account, or refresh the one with the same vendor
/// account id: re-enrolling clears its failure state and bumps the
/// generation, so leases issued before cannot mint. Connected runtimes are
/// sent a fresh vault in the same transaction.
pub async fn save_account(db: &PgPool, input: &SaveAccountInput) -> anyhow::Result<Result<BrokerAccountView, &'static str>> {
    refresh_harness_registry(db).await?;
    let Some(harness_id) = input.harness_id.as_str().filter(|id| is_subscription_harness(id)) else {
        return Ok(Err("Only Codex and Grok support subscription accounts"));
    };
    let account_id = text(&input.account_id, 200);
    if account_id.is_empty() {
        return Ok(Err("The vendor account id is required"));
    }
    if !is_credential_ciphertext(&input.ciphertext) {
        return Ok(Err("The refresh token must be the native app's ciphertext envelope"));
    }
    let vault: Option<i32> = sqlx::query_scalar("select 1 from credential_vaults where id = $1").bind(INSTALL_VAULT_ID).fetch_optional(db).await?;
    if vault.is_none() {
        return Ok(Err("Create the vault in the native app before connecting a subscription account"));
    }
    let existing: Option<String> = sqlx::query_scalar("select id from broker_accounts where harness_id = $1 and account_id = $2 and owner_profile_id = $3")
        .bind(harness_id)
        .bind(&account_id)
        .bind(current())
        .fetch_optional(db)
        .await?;
    let reused = existing.is_some();
    let id = existing.unwrap_or_else(|| new_id("bracct"));
    let name = subscription_harness_name(harness_id);
    let display_name = non_empty(text(&input.display_name, 120)).unwrap_or_else(|| format!("{name} account"));
    let defaults = broker_provider_defaults(harness_id);
    let endpoint = non_empty(text(&input.token_endpoint, 500)).or_else(|| defaults.as_ref().map(|d| d.token_endpoint.clone())).unwrap_or_default();
    let client_id = non_empty(text(&input.client_id, 200)).or_else(|| defaults.as_ref().map(|d| d.client_id.clone())).unwrap_or_default();
    let scope = non_empty(text(&input.oauth_scope, 300)).or_else(|| defaults.as_ref().and_then(|d| d.scope.clone()));
    let profile_id = non_empty(text(&input.profile_id, 120));
    if let Some(profile_id) = &profile_id {
        let profile: Option<String> =
            sqlx::query_scalar("select harness_id from harness_profiles where id = $1 and owner_profile_id = $2")
                .bind(profile_id)
                .bind(current())
                .fetch_optional(db)
                .await?;
        if profile.as_deref() != Some(harness_id) {
            return Ok(Err("The account's profile does not exist for this harness"));
        }
    }

    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into broker_accounts
           (id, harness_id, display_name, account_id, plan_type, vault_id, ciphertext,
            token_endpoint, client_id, oauth_scope, status, status_reason,
            access_ciphertext, access_expires_at, generation, revoked_at, profile_id, owner_profile_id)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'active',null,null,null,1,null,$11,$12)
         on conflict (owner_profile_id, harness_id, account_id) do update set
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
           updated_at = now()",
    )
    .bind(&id)
    .bind(harness_id)
    .bind(&display_name)
    .bind(&account_id)
    .bind(non_empty(text(&input.plan_type, 60)))
    .bind(INSTALL_VAULT_ID)
    .bind(&input.ciphertext)
    .bind(&endpoint)
    .bind(&client_id)
    .bind(&scope)
    .bind(&profile_id)
    .bind(current())
    .execute(&mut *tx)
    .await?;
    end_refresh_lineage(&mut tx, &id).await?;
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: if reused { "broker.account.reconnect" } else { "broker.account.create" },
            subject_kind: "broker",
            subject_id: &id,
            subject_label: &format!("{name} · {display_name}"),
            actor_id: SETTINGS_ACTOR,
            detail: json!({ "harnessId": harness_id, "accountId": account_id }),
        },
    )
    .await?;
    tx.commit().await?;
    match account_row(db, &id).await? {
        Some(row) => Ok(Ok(account_view(&row)?)),
        None => Ok(Err("The account could not be read after saving")),
    }
}

/// The stored fields a reconnect keeps unless the request replaces them, or `None` for an unknown account.
pub async fn reconnect_input(db: &PgPool, id: &str, body: &Value) -> sqlx::Result<Option<SaveAccountInput>> {
    let Some(row) = sqlx::query("select harness_id, display_name, account_id, plan_type, token_endpoint, client_id, oauth_scope from broker_accounts where id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    let stored = |column: &str| -> sqlx::Result<Value> { Ok(row.try_get::<Option<String>, _>(column)?.map_or(Value::Null, Value::String)) };
    let given = |key: &str, column: &str| -> sqlx::Result<Value> {
        match body.get(key).filter(|value| !value.is_null()) {
            Some(value) => Ok(value.clone()),
            None => stored(column),
        }
    };
    Ok(Some(SaveAccountInput {
        harness_id: stored("harness_id")?,
        display_name: given("displayName", "display_name")?,
        account_id: stored("account_id")?,
        plan_type: given("planType", "plan_type")?,
        profile_id: Value::Null,
        ciphertext: body.get("ciphertext").cloned().unwrap_or(Value::Null),
        token_endpoint: given("tokenEndpoint", "token_endpoint")?,
        client_id: given("clientId", "client_id")?,
        oauth_scope: given("oauthScope", "oauth_scope")?,
    }))
}

/// Change one account in a transaction that also records `action` in the
/// ledger; `None` when there is no such account.
async fn change_account(db: &PgPool, id: &str, update: &str, action: &str, announce: bool) -> anyhow::Result<Option<BrokerAccountView>> {
    refresh_harness_registry(db).await?;
    let Some(row) = sqlx::query("select harness_id, display_name, account_id from broker_accounts where id = $1").bind(id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let harness_id: String = row.try_get("harness_id")?;
    let display_name: Option<String> = row.try_get("display_name")?;
    let account_id: Option<String> = row.try_get("account_id")?;
    let mut tx = db.begin().await?;
    sqlx::query(update).bind(id).execute(&mut *tx).await?;
    if announce {
        end_refresh_lineage(&mut tx, id).await?;
    }
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action,
            subject_kind: "broker",
            subject_id: id,
            subject_label: &format!("{} · {}", subscription_harness_name(&harness_id), display_name.unwrap_or_default()),
            actor_id: SETTINGS_ACTOR,
            detail: json!({ "harnessId": harness_id, "accountId": account_id }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(account_row(db, id).await?.map(|row| account_view(&row)).transpose()?)
}

/// Mark the account revoked and destroy its refresh-token ciphertext;
/// connected runtimes stop reading its allowance.
pub async fn revoke_account(db: &PgPool, id: &str) -> anyhow::Result<Option<BrokerAccountView>> {
    change_account(
        db,
        id,
        "update broker_accounts
            set status = 'revoked', status_reason = 'revoked', revoked_at = now(),
                ciphertext = null, access_ciphertext = null, access_expires_at = null,
                generation = generation + 1, updated_at = now()
          where id = $1",
        "broker.account.revoke",
        true,
    )
    .await
}

/// The active accounts whose allowance an approved runtime reads (`brokerUsageProfiles`).
pub async fn broker_usage_profiles(db: &PgPool) -> sqlx::Result<Vec<Value>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "select profile_id, harness_id from broker_accounts
          where profile_id is not null and status = 'active' and ciphertext is not null
          order by created_at",
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(profile_id, harness_id)| json!({ "profileId": profile_id, "harnessId": harness_id })).collect())
}

/// Record that a live billing test passed. Only this explicit operator
/// action moves a harness from credit-backed labelling to proven; a
/// successful mint does not prove how the vendor billed it.
pub async fn record_billing_evidence(db: &PgPool, id: &str) -> anyhow::Result<Option<BrokerAccountView>> {
    change_account(
        db,
        id,
        "update broker_accounts set billing_evidence = 'recorded', live_billing_tested_at = now(), updated_at = now() where id = $1",
        "broker.account.billing-evidence",
        false,
    )
    .await
}

/// Store the vault key sealed to the broker's public key. The plaintext key
/// never arrives here; the broker opens the envelope in memory when it mints.
pub async fn save_vault_key(db: &PgPool, envelope: &Value, fingerprint: &Value) -> anyhow::Result<Result<Option<String>, &'static str>> {
    if !is_sealed_box_envelope(envelope) {
        return Ok(Err("The sealed vault key is malformed"));
    }
    let fingerprint = fingerprint.as_str().map(|text| js::truncate(js::trim(text), 200));
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into broker_vault_keys (id, envelope, fingerprint) values ($1,$2,$3)
         on conflict (id) do update set envelope = excluded.envelope, fingerprint = excluded.fingerprint, updated_at = now()",
    )
    .bind(BROKER_VAULT_ROW)
    .bind(envelope)
    .bind(&fingerprint)
    .execute(&mut *tx)
    .await?;
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: "broker.vault.seal",
            subject_kind: "vault",
            subject_id: BROKER_VAULT_ROW,
            subject_label: "Credential broker",
            actor_id: SETTINGS_ACTOR,
            detail: json!({ "fingerprint": fingerprint }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(fingerprint))
}

/// `applyBrokerRotation`: swap the re-encrypted refresh tokens in the vault
/// rotation's transaction. The sealed vault key is dropped with the old key,
/// so a forgotten re-seal fails closed instead of minting with a stale key.
pub async fn apply_rotation(tx: &mut PgConnection, replacements: &IndexMap<String, CredentialCiphertext>) -> anyhow::Result<()> {
    for (id, ciphertext) in replacements {
        sqlx::query(
            "update broker_accounts set ciphertext = $2, access_ciphertext = null,
                    access_expires_at = null, generation = generation + 1, updated_at = now()
              where id = $1 and status <> 'revoked'",
        )
        .bind(id)
        .bind(serde_json::to_value(ciphertext)?)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("delete from broker_vault_keys where id = $1").bind(BROKER_VAULT_ROW).execute(&mut *tx).await?;
    Ok(())
}

/// How a run on a harness the broker does not serve pays: whatever it signs in with.
pub const OWN_SIGN_IN_LABEL: &str = "Harness sign-in";

/// What `resolveBilling` decides from.
pub struct ResolveBillingInput<'a> {
    pub adapter: &'a str,
    pub profile_id: Option<&'a str>,
    pub profile_settings: &'a Value,
    pub project_configuration: &'a Value,
}

/// A run's billing (`{ mode, label, source, accountId }`) and the broker
/// account a subscription run draws on (its row as `select *` reads it), or null.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedBilling {
    pub billing: Value,
    pub account: Value,
}

/// One of the acting profile's subscription accounts: `sql` names it by `$1`
/// and its owner by `$2`.
async fn broker_account(db: &PgPool, sql: &str, key: &str) -> sqlx::Result<Option<Value>> {
    Ok(sqlx::query(sql).bind(key).bind(current()).fetch_optional(db).await?.map(|row| Value::Object(crate::db::node_row(&row))))
}

/// `accountKeyBilling`: `credits` when the profile holds an API key (a credits method).
async fn account_key_billing(db: &PgPool, profile_id: Option<&str>) -> sqlx::Result<Option<BillingMode>> {
    let Some(profile_id) = profile_id else { return Ok(None) };
    let kinds: Vec<String> = sqlx::query_scalar("select kind from harness_credentials where profile_id = $1").bind(profile_id).fetch_all(db).await?;
    let methods = autopilot_contracts::harnesses::harness_credential_methods();
    let credits = kinds.iter().any(|kind| {
        methods
            .iter()
            .find(|(_, method)| method.kind.as_deref() == Some(kind.as_str()))
            .is_some_and(|(_, method)| method.billing == BillingMode::Credits)
    });
    Ok(credits.then_some(BillingMode::Credits))
}

/// `resolveBilling`: how a run pays, decided before it is leased. Profile
/// beats project, an absent setting is credits, and a subscription run needs
/// a healthy broker account now; it never falls back to credits.
pub async fn resolve_billing(db: &PgPool, input: &ResolveBillingInput<'_>) -> anyhow::Result<Result<ResolvedBilling, String>> {
    let profile_id = input.profile_id.filter(|id| !id.is_empty());
    let linked = match profile_id {
        Some(profile_id) => {
            broker_account(db, "select * from broker_accounts where profile_id = $1 and owner_profile_id = $2 and status <> 'revoked' order by created_at limit 1", profile_id).await?
        }
        None => None,
    };
    let from_profile = match autopilot_contracts::credential_broker::profile_billing_mode(input.profile_settings) {
        Some(mode) => Some(mode),
        None if linked.is_some() => Some(BillingMode::Subscription),
        None => account_key_billing(db, profile_id).await?,
    };
    let from_project = autopilot_contracts::credential_broker::project_billing_mode(input.project_configuration);
    let mode = from_profile.or(from_project).unwrap_or(BillingMode::Credits);
    let source = if from_profile.is_some() {
        "profile"
    } else if from_project.is_some() {
        "project"
    } else {
        "default"
    };
    let credits = |label: &str| ResolvedBilling {
        billing: json!({ "mode": "credits", "label": label, "source": source, "accountId": null }),
        account: Value::Null,
    };

    if mode == BillingMode::Credits {
        let own_sign_in = source == "default" && !is_subscription_harness(input.adapter);
        return Ok(Ok(credits(if own_sign_in { OWN_SIGN_IN_LABEL } else { BillingMode::Credits.label() })));
    }
    if !is_subscription_harness(input.adapter) {
        if source == "project" {
            return Ok(Ok(credits(OWN_SIGN_IN_LABEL)));
        }
        return Ok(Err(format!(
            "Subscription usage through the broker is only available for Codex and Grok; {} uses its own sign-in.",
            input.adapter
        )));
    }
    let account = match linked {
        Some(account) => Some(account),
        None => {
            broker_account(
                db,
                "select * from broker_accounts where harness_id = $1 and status <> 'revoked' and owner_profile_id = $2
                  order by (profile_id is null) desc, created_at limit 1",
                input.adapter,
            )
            .await?
        }
    };
    let name = subscription_harness_name(input.adapter);
    let Some(account) = account else {
        return Ok(Err(format!(
            "This run is set to subscription usage, but no {name} account is connected to the credential broker. Connect one in Settings or set the run to API credits."
        )));
    };
    if account.get("status").and_then(Value::as_str) != Some("active") {
        return Ok(Err(format!(
            "{name} needs a reconnect: {} {}",
            reconnect_reason_label(account.get("status_reason").and_then(Value::as_str)),
            reconnect_instruction(input.adapter)
        )));
    }
    let evidence =
        if account.get("billing_evidence").and_then(Value::as_str) == Some("recorded") { BillingEvidence::Recorded } else { BillingEvidence::Unverified };
    let account_id = js::to_string(account.get("id")).unwrap_or_default();
    Ok(Ok(ResolvedBilling {
        billing: json!({ "mode": "subscription", "label": evidence.subscription_label(), "source": source, "accountId": account_id }),
        account,
    }))
}

/// `Number(account.generation ?? 1)`.
fn generation_of(account: &Value) -> i64 {
    match account.get("generation") {
        Some(Value::Number(number)) => number.as_i64().unwrap_or(1),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(1),
        _ => 1,
    }
}

/// `issueBrokerCapability` for a workstream lease: the mint capability bound
/// to its `leases` row; none for a credits run.
pub async fn issue_broker_capability(db: &PgPool, lease_id: &str, billing: &Value, account: &Value) -> anyhow::Result<Option<Value>> {
    issue_capability(db, "leases", lease_id, billing, account).await
}

/// `billChatTurn`: a claimed turn's billing and mint capability, kept on its row in `table` (`chat_turns` or `node_turns`), or why it cannot be billed.
pub async fn bill_turn(db: &PgPool, table: &str, turn_id: &str, input: &ResolveBillingInput<'_>) -> anyhow::Result<Result<(Value, Option<Value>), String>> {
    match resolve_billing(db, input).await? {
        Ok(resolved) => {
            let broker = issue_capability(db, table, turn_id, &resolved.billing, &resolved.account).await?;
            Ok(Ok((resolved.billing, broker)))
        }
        Err(error) => Ok(Err(error)),
    }
}

async fn issue_capability(db: &PgPool, table: &str, id: &str, billing: &Value, account: &Value) -> anyhow::Result<Option<Value>> {
    if billing.get("mode").and_then(Value::as_str) != Some("subscription") || !account.is_object() {
        return Ok(None);
    }
    let mut secret = [0u8; 32];
    getrandom::getrandom(&mut secret)?;
    let token = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, secret);
    let generation = generation_of(account);
    let account_id = js::to_string(account.get("id")).unwrap_or_default();
    sqlx::query(&format!("update {table} set broker_token = $2, broker_account_id = $3, broker_generation = $4 where id = $1"))
        .bind(id)
        .bind(&token)
        .bind(&account_id)
        .bind(generation as i32)
        .execute(db)
        .await?;
    Ok(Some(json!({
        "mintPath": "/api/broker/mint",
        "token": token,
        "accountId": account_id,
        "harnessId": account.get("harness_id").cloned().unwrap_or(Value::Null),
        "generation": generation,
    })))
}

#[cfg(test)]
mod billing_tests {
    use super::*;

    #[test]
    fn a_generation_read_as_text_or_missing_is_a_number() {
        assert_eq!(generation_of(&json!({ "generation": "3" })), 3);
        assert_eq!(generation_of(&json!({ "generation": 2 })), 2);
        assert_eq!(generation_of(&json!({})), 1);
    }
}
