//! Credential metadata for the harness views, and what an approved runtime is
//! sent on connecting. Port of `credentialSummaries`, `credentialKeyForProfile`,
//! `vaultEnvelopeForRuntime`, `runtimeVaultAccess`, `credentialProbesForRuntime` and the vault
//! writes (`saveVault`, `rewrapVault`, `saveCredential`, `rotateVault`,
//! `vaultAcceptsSecrets`) and the credential a workstream lease carries
//! (`leaseCredentialFor`) in `apps/plugin-host/src/domain/harness-credentials.ts`,
//! which keeps its writers and its lease path for its in-process callers.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::commands::{HarnessCredentialSave, HarnessVaultRotate, HarnessVaultSave, RotatedCiphertext};
use autopilot_contracts::harness_credentials::{
    credential_spec_for_kind, is_credential_ciphertext, is_sealed_box_envelope, CredentialCiphertext, HarnessCredentialSummary, VaultRecipient,
    VaultRecipientKind, VaultView,
};
use autopilot_contracts::js;
use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};

use crate::db::iso;
use crate::domain::ids::new_id;
use crate::domain::settings_audit::{self, AuditInput, SETTINGS_ACTOR};
use crate::domain::vault::{self, INSTALL_VAULT_ID};
use crate::domain::credential_broker;
use crate::plugins::refresh_harness_registry;
use crate::profile_scope::current;

/// The key a profile's allowance and run serialisation are counted under.
pub fn credential_key_for_profile(profile_id: &str) -> Option<String> {
    (!profile_id.is_empty()).then(|| format!("credential:{profile_id}"))
}

/// The acting profile's credentials, oldest first, by harness account id.
/// Never a value.
pub async fn credential_summaries(db: &PgPool) -> sqlx::Result<HashMap<String, Vec<HarnessCredentialSummary>>> {
    let rows: Vec<(String, String, DateTime<Utc>)> =
        sqlx::query_as("select profile_id, kind, created_at from harness_credentials where owner_profile_id = $1 order by created_at asc")
            .bind(current())
            .fetch_all(db)
            .await?;
    let mut by_profile: HashMap<String, Vec<HarnessCredentialSummary>> = HashMap::new();
    for (profile_id, kind, created_at) in rows {
        let Some(spec) = credential_spec_for_kind(&kind) else { continue };
        by_profile.entry(profile_id).or_default().push(HarnessCredentialSummary {
            kind: spec.kind,
            env_var: spec.env_var,
            created_at: iso(created_at),
        });
    }
    Ok(by_profile)
}

/// Why this runtime may not receive a credential from this vault, or `None` when it may.
pub async fn runtime_vault_access(db: &PgPool, runtime_id: &str, vault_id: &str) -> sqlx::Result<Option<String>> {
    let runtime: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("select approval_state, fingerprint from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    let fingerprint = match runtime {
        Some((Some(state), Some(fingerprint))) if state == "approved" && !fingerprint.is_empty() => fingerprint,
        _ => return Ok(Some(format!("runtime {runtime_id} is not approved to receive credentials"))),
    };
    let wrapped: Option<i32> = sqlx::query_scalar(
        "select 1 from credential_vault_recipients
          where vault_id = $1 and recipient_kind = 'runtime' and recipient_id = $2
            and recipient_fingerprint = $3
          limit 1",
    )
    .bind(vault_id)
    .bind(runtime_id)
    .bind(&fingerprint)
    .fetch_optional(db)
    .await?;
    Ok(wrapped.is_none().then(|| {
        format!("the vault key is not wrapped for runtime {runtime_id}; approve it and rewrap the vault before it can run this credential")
    }))
}

/// `runtimeVaultAccess(db, runtimeId)` over the install vault: whether this runtime may be sent its ciphertext.
pub async fn runtime_vault_access_ok(db: &PgPool, runtime_id: &str) -> sqlx::Result<bool> {
    Ok(runtime_vault_access(db, runtime_id, INSTALL_VAULT_ID).await?.is_none())
}

/// What `leaseCredentialFor` answers: `ok` false when the credential cannot
/// travel to this runtime (`error` says why); `credential` is null for a
/// profile without one.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseCredential {
    pub ok: bool,
    pub credential: Value,
    pub error: Option<String>,
}

impl LeaseCredential {
    fn none() -> LeaseCredential {
        LeaseCredential { ok: true, credential: Value::Null, error: None }
    }

    fn refused(error: String) -> LeaseCredential {
        LeaseCredential { ok: false, credential: Value::Null, error: Some(error) }
    }
}

/// `credentialUnavailableReason`: why a turn waits for another computer.
pub fn credential_unavailable_reason(detail: &str) -> String {
    format!("Waiting for a computer that can open this account's credential ({detail}).")
}

/// `leaseCredentialFor`: one account's credential for a lease, ciphertext
/// only, or why it cannot be delivered. Records that it was used. Only the
/// acting profile's: a lease built for one profile's run never carries
/// another profile's credential, even when it names its account.
pub async fn lease_credential_for(db: &PgPool, runtime_id: &str, profile_id: Option<&str>) -> anyhow::Result<LeaseCredential> {
    let Some(profile_id) = profile_id.filter(|id| !id.is_empty()) else { return Ok(LeaseCredential::none()) };
    let row: Option<(String, String, Option<String>, Option<Value>)> = sqlx::query_as(
        "select id, kind, vault_id, ciphertext from harness_credentials where profile_id = $1 and owner_profile_id = $2 order by created_at asc limit 1",
    )
    .bind(profile_id)
    .bind(current())
    .fetch_optional(db)
    .await?;
    let Some((id, kind, vault_id, ciphertext)) = row else { return Ok(LeaseCredential::none()) };
    let Some(spec) = credential_spec_for_kind(&kind) else {
        return Ok(LeaseCredential::refused(format!("the credential attached to profile {profile_id} has an unknown kind")));
    };
    let ciphertext = ciphertext.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null);
    if !is_credential_ciphertext(&ciphertext) {
        return Ok(LeaseCredential::refused(format!("the credential attached to profile {profile_id} is not a valid ciphertext envelope")));
    }
    if let Some(error) = runtime_vault_access(db, runtime_id, vault_id.as_deref().unwrap_or("null")).await? {
        return Ok(LeaseCredential::refused(error));
    }
    sqlx::query("update harness_credentials set last_used_at = now() where id = $1").bind(&id).execute(db).await?;
    Ok(LeaseCredential {
        ok: true,
        credential: json!({ "profileId": profile_id, "kind": spec.kind, "envVar": spec.env_var, "ciphertext": ciphertext }),
        error: None,
    })
}

/// The vault key sealed to this runtime's current key, or null.
pub async fn vault_envelope_for_runtime(db: &PgPool, runtime_id: &str, fingerprint: Option<&str>) -> sqlx::Result<Value> {
    let Some(fingerprint) = fingerprint else { return Ok(Value::Null) };
    let envelope: Option<Value> = sqlx::query_scalar(
        "select envelope from credential_vault_recipients
          where vault_id = $1 and recipient_kind = 'runtime' and recipient_id = $2
            and recipient_fingerprint = $3
          limit 1",
    )
    .bind(INSTALL_VAULT_ID)
    .bind(runtime_id)
    .bind(fingerprint)
    .fetch_optional(db)
    .await?;
    Ok(envelope.filter(is_sealed_box_envelope).unwrap_or(Value::Null))
}

/// The credential ciphertexts this runtime can open. A profile whose vault is
/// not wrapped for its key is left out: a lease would fail.
pub async fn credential_probes_for_runtime(db: &PgPool, runtime_id: &str, fingerprint: Option<&str>) -> anyhow::Result<Vec<Value>> {
    let Some(fingerprint) = fingerprint else { return Ok(Vec::new()) };
    refresh_harness_registry(db).await?;
    let rows: Vec<(String, String, String, Value)> = sqlx::query_as(
        "select hc.profile_id, hc.harness_id, hc.kind, hc.ciphertext
           from harness_credentials hc
           join credential_vault_recipients r
             on r.vault_id = hc.vault_id
            and r.recipient_kind = 'runtime'
            and r.recipient_id = $1
            and r.recipient_fingerprint = $2
          order by hc.profile_id",
    )
    .bind(runtime_id)
    .bind(fingerprint)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(profile_id, harness_id, kind, ciphertext)| {
            let spec = credential_spec_for_kind(&kind)?;
            is_credential_ciphertext(&ciphertext).then(|| {
                json!({ "profileId": profile_id, "harnessId": harness_id, "kind": spec.kind, "envVar": spec.env_var, "ciphertext": ciphertext })
            })
        })
        .collect())
}

/// Every wrapped copy is well formed, once per key, and sealed to an approved key's current fingerprint.
async fn validate_recipients(db: &PgPool, recipients: &[VaultRecipient]) -> sqlx::Result<Result<Vec<VaultRecipient>, String>> {
    let mut seen = HashSet::new();
    let mut checked = Vec::new();
    for candidate in recipients {
        let id = js::trim(&candidate.id).to_string();
        if id.is_empty() || js::length(&candidate.id) > 200 || !candidate.envelope.valid() {
            return Ok(Err("a wrapped vault key is malformed".into()));
        }
        let key = format!("{}:{id}", candidate.kind.as_str());
        if !seen.insert(key.clone()) {
            return Ok(Err(format!("duplicate wrapped copy for {key}")));
        }
        let (table, subject, noun, unapproved) = match candidate.kind {
            VaultRecipientKind::Runtime => ("runtimes", "runtime", "runtime", "an approved runtime"),
            VaultRecipientKind::Device => ("client_devices", "client device", "device", "an approved device"),
        };
        let row: Option<(Option<String>, Option<String>, Option<String>)> =
            sqlx::query_as(&format!("select public_key, fingerprint, approval_state from {table} where id = $1")).bind(&id).fetch_optional(db).await?;
        let Some((public_key, fingerprint, approval)) = row else { return Ok(Err(format!("unknown {subject} {id}"))) };
        if approval.as_deref() != Some("approved") || public_key.is_none_or(|key| key.is_empty()) {
            return Ok(Err(format!("{subject} {id} is not {unapproved} with a key")));
        }
        let Some(sealed_to) = candidate.fingerprint.as_deref().filter(|fingerprint| !fingerprint.is_empty()) else {
            return Ok(Err(format!("the wrapped copy for {noun} {id} must name its fingerprint")));
        };
        if fingerprint.as_deref() != Some(sealed_to) {
            return Ok(Err(format!("the wrapped copy for {noun} {id} does not match its approved fingerprint")));
        }
        checked.push(VaultRecipient { id, ..candidate.clone() });
    }
    Ok(Ok(checked))
}

async fn replace_recipients(tx: &mut PgConnection, recipients: &[VaultRecipient]) -> anyhow::Result<()> {
    sqlx::query("delete from credential_vault_recipients where vault_id = $1").bind(INSTALL_VAULT_ID).execute(&mut *tx).await?;
    for recipient in recipients {
        sqlx::query(
            "insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope)
             values ($1,$2,$3,$4,$5)",
        )
        .bind(INSTALL_VAULT_ID)
        .bind(recipient.kind.as_str())
        .bind(&recipient.id)
        .bind(&recipient.fingerprint)
        .bind(serde_json::to_value(&recipient.envelope)?)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn store_recovery_wrap(tx: &mut PgConnection, wrap: &impl serde::Serialize) -> anyhow::Result<()> {
    sqlx::query(
        "insert into credential_vaults (id, recovery_wrap) values ($1,$2)
         on conflict (id) do update set recovery_wrap = excluded.recovery_wrap, updated_at = now()",
    )
    .bind(INSTALL_VAULT_ID)
    .bind(serde_json::to_value(wrap)?)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn read_back(db: &PgPool, after: &str) -> sqlx::Result<Result<VaultView, String>> {
    Ok(vault::vault(db).await?.ok_or_else(|| format!("the vault could not be read after {after}")))
}

/// Create or replace the vault and its wrapped copies; connected runtimes get the new copy.
pub async fn save_vault(db: &PgPool, input: &HarnessVaultSave) -> anyhow::Result<Result<VaultView, String>> {
    if !input.recovery_wrap.valid() {
        return Ok(Err("the recovery wrap must be the app's vault-key ciphertext".into()));
    }
    let recipients = match validate_recipients(db, &input.recipients).await? {
        Ok(recipients) => recipients,
        Err(error) => return Ok(Err(error)),
    };
    let mut tx = db.begin().await?;
    store_recovery_wrap(&mut tx, &input.recovery_wrap).await?;
    replace_recipients(&mut tx, &recipients).await?;
    tx.commit().await?;
    Ok(read_back(db, "saving").await?)
}

/// Replace the wrapped copies after a recovery on a fresh device.
pub async fn rewrap_vault(db: &PgPool, recipients: &[VaultRecipient]) -> anyhow::Result<Result<VaultView, String>> {
    if vault::vault(db).await?.is_none() {
        return Ok(Err("No vault exists yet; enter the recovery key first".into()));
    }
    let recipients = match validate_recipients(db, recipients).await? {
        Ok(recipients) => recipients,
        Err(error) => return Ok(Err(error)),
    };
    let mut tx = db.begin().await?;
    replace_recipients(&mut tx, &recipients).await?;
    sqlx::query("update credential_vaults set updated_at = now() where id = $1").bind(INSTALL_VAULT_ID).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(read_back(db, "rewrapping").await?)
}

/// The vault exists and is wrapped for every approved key, so a new secret is deliverable everywhere.
pub async fn vault_accepts_secrets(db: &PgPool) -> sqlx::Result<Result<VaultView, String>> {
    let Some(vault) = vault::vault(db).await? else {
        return Ok(Err("Create the vault in the native app before attaching a credential".into()));
    };
    let approved: Vec<(String, String)> = sqlx::query_as(
        "select 'runtime', id from runtimes where approval_state = 'approved' and public_key is not null
         union all
         select 'device', id from client_devices where approval_state = 'approved' and public_key is not null",
    )
    .fetch_all(db)
    .await?;
    let wrapped: HashSet<(&str, &str)> = vault.recipients.iter().map(|recipient| (recipient.kind.as_str(), recipient.id.as_str())).collect();
    let missing: Vec<&(String, String)> = approved.iter().filter(|(kind, id)| !wrapped.contains(&(kind.as_str(), id.as_str()))).collect();
    if missing.is_empty() {
        return Ok(Ok(vault));
    }
    let mut kinds: Vec<&str> = Vec::new();
    for (kind, _) in &missing {
        if !kinds.contains(&kind.as_str()) {
            kinds.push(kind);
        }
    }
    let ids: Vec<&str> = missing.iter().map(|(_, id)| id.as_str()).collect();
    Ok(Err(format!("The vault key is not wrapped for approved {} {}", kinds.join(" and "), ids.join(", "))))
}

/// Attach one encrypted credential to a harness profile, or replace the one of its kind.
pub async fn save_credential(db: &PgPool, input: &HarnessCredentialSave) -> anyhow::Result<Result<HarnessCredentialSummary, String>> {
    let profile_id = js::trim(&input.profile_id).to_string();
    if profile_id.is_empty() {
        return Ok(Err("A harness profile is required".into()));
    }
    refresh_harness_registry(db).await?;
    let Some(spec) = credential_spec_for_kind(&input.kind) else { return Ok(Err("Unknown headless credential kind".into())) };
    if !input.ciphertext.valid() {
        return Ok(Err("The credential must be the native app's ciphertext envelope".into()));
    }
    let profile: Option<(String, Option<String>)> = sqlx::query_as("select harness_id, name from harness_profiles where id = $1 and owner_profile_id = $2")
        .bind(&profile_id)
        .bind(current())
        .fetch_optional(db)
        .await?;
    let Some((harness_id, name)) = profile else { return Ok(Err("Unknown harness profile".into())) };
    if harness_id != spec.harness_id {
        return Ok(Err(format!("{} belongs to {}, not {harness_id}", spec.label, spec.harness_id)));
    }
    if let Err(error) = vault_accepts_secrets(db).await? {
        return Ok(Err(error));
    }
    let existing: Option<String> = sqlx::query_scalar("select id from harness_credentials where profile_id = $1 and kind = $2")
        .bind(&profile_id)
        .bind(&spec.kind)
        .fetch_optional(db)
        .await?;
    let action = if existing.is_some() { "credential.rotate" } else { "credential.create" };
    let id = existing.unwrap_or_else(|| new_id("cred"));
    let label = format!("{} · {}", spec.label, name.unwrap_or_else(|| profile_id.clone()));
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext)
         values ($1,$2,$3,$4,$5,$6)
         on conflict (profile_id, kind) do update
           set ciphertext = excluded.ciphertext, vault_id = excluded.vault_id, updated_at = now()",
    )
    .bind(&id)
    .bind(&profile_id)
    .bind(&spec.harness_id)
    .bind(&spec.kind)
    .bind(INSTALL_VAULT_ID)
    .bind(serde_json::to_value(&input.ciphertext)?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("update harness_profiles set credential_rejected_at = null where id = $1").bind(&profile_id).execute(&mut *tx).await?;
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action,
            subject_kind: "credential",
            subject_id: &id,
            subject_label: &label,
            actor_id: SETTINGS_ACTOR,
            detail: json!({ "profileId": profile_id, "harnessId": spec.harness_id, "kind": spec.kind }),
        },
    )
    .await?;
    tx.commit().await?;
    let created_at: Option<DateTime<Utc>> = sqlx::query_scalar("select created_at from harness_credentials where profile_id = $1 and kind = $2")
        .bind(&profile_id)
        .bind(&spec.kind)
        .fetch_optional(db)
        .await?;
    Ok(Ok(HarnessCredentialSummary { kind: spec.kind, env_var: spec.env_var, created_at: iso(created_at.unwrap_or_else(Utc::now)) }))
}

/// One kind of rotated ciphertext against the rows it replaces: every stored id exactly once, nothing unknown, each valid.
/// A kind the client may omit (named by `omitted`) is refused only while something of it is stored.
fn rotation_replacements(
    expected: &[String],
    candidates: Option<&[RotatedCiphertext]>,
    omitted: Option<&str>,
    (one, many): (&str, &str),
) -> Result<IndexMap<String, CredentialCiphertext>, String> {
    if let (None, Some(omitted)) = (candidates, omitted) {
        if !expected.is_empty() {
            return Err(format!("the vault rotation is missing the {omitted}"));
        }
    }
    let mut replacements = IndexMap::new();
    for candidate in candidates.unwrap_or_default() {
        let id = js::trim(&candidate.id).to_string();
        if id.is_empty() {
            return Err(format!("a rotated {one} has no id"));
        }
        if replacements.contains_key(&id) {
            return Err(format!("duplicate rotated {one} {id}"));
        }
        if !expected.contains(&id) {
            return Err(format!("unknown {one} {id}"));
        }
        if !candidate.ciphertext.valid() {
            return Err(format!("rotated {one} {id} is not a valid ciphertext envelope"));
        }
        replacements.insert(id, candidate.ciphertext.clone());
    }
    let missing: Vec<&str> = expected.iter().filter(|id| !replacements.contains_key(*id)).map(String::as_str).collect();
    if !missing.is_empty() {
        return Err(format!("the vault rotation is missing {} {}", if missing.len() == 1 { one } else { many }, missing.join(", ")));
    }
    Ok(replacements)
}


async fn update_ciphertexts(tx: &mut PgConnection, table: &str, replacements: &IndexMap<String, CredentialCiphertext>) -> anyhow::Result<()> {
    for (id, ciphertext) in replacements {
        sqlx::query(&format!("update {table} set ciphertext = $2, updated_at = now() where id = $1"))
            .bind(id)
            .bind(serde_json::to_value(ciphertext)?)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

/// Re-encrypt every secret and re-wrap the vault key in one transaction. The
/// replacement sets must cover exactly the stored rows, or nothing is written.
pub async fn rotate_vault(db: &PgPool, input: &HarnessVaultRotate) -> anyhow::Result<Result<VaultView, String>> {
    if !input.recovery_wrap.valid() {
        return Ok(Err("the recovery wrap must be the app's new vault-key ciphertext".into()));
    }
    let recipients = match validate_recipients(db, &input.recipients).await? {
        Ok(recipients) => recipients,
        Err(error) => return Ok(Err(error)),
    };
    let stored: Vec<String> = sqlx::query_scalar("select id from harness_credentials order by id").fetch_all(db).await?;
    let current = vault::rotation(db).await?;
    let brokers: Vec<String> = current.broker_accounts.into_iter().map(|account| account.id).collect();
    let files: Vec<String> = sqlx::query_scalar("select id from project_vault_files order by id").fetch_all(db).await?;
    let grants: Vec<String> = current.access_grants.into_iter().map(|grant| grant.id).collect();
    let checked = (|| {
        Ok::<_, String>((
            rotation_replacements(&stored, Some(&input.credentials), None, ("credential", "credentials"))?,
            rotation_replacements(
                &brokers,
                input.broker_accounts.as_deref(),
                Some("subscription account credentials"),
                ("subscription account", "subscription accounts"),
            )?,
            rotation_replacements(&files, input.project_files.as_deref(), Some("project vault files"), ("project vault file", "project vault files"))?,
            rotation_replacements(
                &grants,
                input.access_grants.as_deref(),
                Some("environment access credentials"),
                ("environment access credential", "environment access credentials"),
            )?,
        ))
    })();
    let (credentials, brokers, files, grants) = match checked {
        Ok(sets) => sets,
        Err(error) => return Ok(Err(error)),
    };

    let mut tx = db.begin().await?;
    store_recovery_wrap(&mut tx, &input.recovery_wrap).await?;
    replace_recipients(&mut tx, &recipients).await?;
    update_ciphertexts(&mut tx, "harness_credentials", &credentials).await?;
    credential_broker::apply_rotation(&mut tx, &brokers).await?;
    update_ciphertexts(&mut tx, "access_grants", &grants).await?;
    update_ciphertexts(&mut tx, "project_vault_files", &files).await?;
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: "vault.rotate",
            subject_kind: "vault",
            subject_id: INSTALL_VAULT_ID,
            subject_label: "Credential vault",
            actor_id: SETTINGS_ACTOR,
            detail: json!({
                "credentials": credentials.len(),
                "recipients": recipients.len(),
                "brokerAccounts": brokers.len(),
                "projectFiles": files.len(),
                "accessGrants": grants.len(),
            }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(read_back(db, "rotating").await?)
}
