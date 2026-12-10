//! The credential vault as Settings reads it: the vault (ciphertext and who
//! holds a wrapped copy of its key), the stored credentials, the devices and
//! computers that may hold it, and the audit ledger. No credential value or
//! ciphertext is returned, except by the rotation read, which hands the
//! native app every envelope it must re-encrypt. The writes, including the
//! rotation itself, are in `harness_credentials`.

use std::collections::{BTreeMap, BTreeSet};

use autopilot_contracts::computers::{group_computers, InstallableHarnessRef, RuntimeHarnessSummary};
use autopilot_contracts::harness_credentials::{
    credential_spec_for_kind, CredentialCiphertext, RecoveryWrap, VaultRecipientKind, VaultRecipientSummary, VaultView,
};
use autopilot_contracts::harnesses::harness_catalog;
use autopilot_contracts::parse_opt;
use autopilot_contracts::vault_settings::{
    CredentialProfileRef, HarnessCredentialView, VaultAuditEntry, VaultAuditSubjectKind, VaultDeviceView, VaultRotationAccessGrant,
    VaultRotationBrokerAccount, VaultRotationCredential, VaultRotationRecipientRef, VaultRotationView, VaultSettingsView,
};
use autopilot_contracts::views::{RuntimeStatus, RuntimeView};
use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::{accounts, client_devices, project_vault, runtimes};
use crate::plugins::refresh_harness_registry;

pub const INSTALL_VAULT_ID: &str = "vault_install";

/// A client device counts as online when it was seen in the last five minutes.
const DEVICE_ONLINE_MS: i64 = 5 * 60_000;

/// The install's vault, or `None` before one is set up.
pub async fn vault(db: &PgPool) -> sqlx::Result<Option<VaultView>> {
    let Some(row) = sqlx::query("select recovery_wrap, created_at, updated_at from credential_vaults where id = $1")
        .bind(INSTALL_VAULT_ID)
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    let recipients: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "select recipient_kind, recipient_id, recipient_fingerprint from credential_vault_recipients
          where vault_id = $1 order by recipient_kind, recipient_id",
    )
    .bind(INSTALL_VAULT_ID)
    .fetch_all(db)
    .await?;
    let wrap: Value = row.try_get("recovery_wrap")?;
    let recovery_wrap: RecoveryWrap = serde_json::from_value(wrap).map_err(|err| sqlx::Error::Decode(Box::new(err)))?;
    Ok(Some(VaultView {
        id: INSTALL_VAULT_ID.to_string(),
        recovery_wrap,
        recipients: recipients
            .into_iter()
            .map(|(kind, id, fingerprint)| VaultRecipientSummary {
                kind: if kind == "device" { VaultRecipientKind::Device } else { VaultRecipientKind::Runtime },
                id,
                fingerprint,
            })
            .collect(),
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
    }))
}

fn harness_name(harness_id: &str) -> String {
    harness_catalog().into_iter().find(|harness| harness.id == harness_id).map_or_else(|| harness_id.to_string(), |harness| harness.name)
}

/// The acting profile's stored credentials, one per credential with the
/// accounts that use it.
pub async fn credentials(db: &PgPool) -> sqlx::Result<Vec<HarnessCredentialView>> {
    let rows = sqlx::query(
        "select hc.id, hc.profile_id, hp.name as profile_name, hc.kind, hc.created_at, hc.updated_at, hc.last_used_at
           from harness_credentials hc
           join harness_profiles hp on hp.id = hc.profile_id
          where hc.owner_profile_id = $1
          order by hc.harness_id, hc.kind, hp.name",
    )
    .bind(crate::profile_scope::current())
    .fetch_all(db)
    .await?;
    let mut views: IndexMap<String, HarnessCredentialView> = IndexMap::new();
    for row in &rows {
        let kind: String = row.try_get("kind")?;
        let Some(spec) = credential_spec_for_kind(&kind) else { continue };
        let id: String = row.try_get("id")?;
        let profile_id: String = row.try_get("profile_id")?;
        let name = row.try_get::<Option<String>, _>("profile_name")?.filter(|name| !name.is_empty()).unwrap_or_else(|| profile_id.clone());
        let profile = CredentialProfileRef { id: profile_id, name };
        if let Some(existing) = views.get_mut(&id) {
            if !existing.profiles.iter().any(|known| known.id == profile.id) {
                existing.profiles.push(profile);
            }
            continue;
        }
        views.insert(
            id.clone(),
            HarnessCredentialView {
                id,
                harness_name: harness_name(&spec.harness_id),
                kind: spec.kind,
                env_var: spec.env_var,
                label: spec.label,
                harness_id: spec.harness_id,
                profiles: vec![profile],
                created_at: iso(row.try_get("created_at")?),
                updated_at: iso(row.try_get("updated_at")?),
                last_used_at: iso_opt(row.try_get("last_used_at")?),
            },
        );
    }
    Ok(views.into_values().collect())
}

/// The newest settings ledger entries as the acting profile sees it: its own credentials'
/// and subscription accounts' entries, and the install's (the vault key,
/// computers and devices).
pub async fn audit(db: &PgPool, limit: i64) -> sqlx::Result<Vec<VaultAuditEntry>> {
    let rows = sqlx::query(
        "select id, action, subject_kind, subject_id, subject_label, actor_id, detail, created_at from settings_audit
          where owner_profile_id = $2 or subject_kind not in ('credential', 'broker')
          order by created_at desc, id desc limit $1",
    )
    .bind(limit.clamp(1, 200))
    .bind(crate::profile_scope::current())
    .fetch_all(db)
    .await?;
    rows.iter()
        .filter_map(|row| {
            let kind: String = match row.try_get("subject_kind") {
                Ok(kind) => kind,
                Err(err) => return Some(Err(err)),
            };
            // An entry about a kind the contract does not know is left out rather than mislabelled.
            let subject_kind = parse_opt::<VaultAuditSubjectKind>(&json!(kind))?;
            Some((|| {
                let detail = match row.try_get::<Option<Value>, _>("detail")? {
                    Some(Value::Object(map)) => map,
                    Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or_default(),
                    _ => Map::new(),
                };
                Ok(VaultAuditEntry {
                    id: row.try_get("id")?,
                    action: row.try_get("action")?,
                    subject_kind,
                    subject_id: row.try_get("subject_id")?,
                    subject_label: row.try_get::<Option<String>, _>("subject_label")?.unwrap_or_default(),
                    actor_id: row.try_get("actor_id")?,
                    detail,
                    created_at: iso(row.try_get("created_at")?),
                })
            })())
        })
        .collect()
}

fn wrapped(vault: Option<&VaultView>, kind: VaultRecipientKind, id: &str, fingerprint: Option<&str>) -> bool {
    let (Some(vault), Some(fingerprint)) = (vault, fingerprint) else { return false };
    vault.recipients.iter().any(|recipient| recipient.kind == kind && recipient.id == id && recipient.fingerprint.as_deref() == Some(fingerprint))
}

fn device_online(last_seen: Option<&str>, now: DateTime<Utc>) -> bool {
    last_seen
        .and_then(|seen| DateTime::parse_from_rfc3339(seen).ok())
        .is_some_and(|seen| now.timestamp_millis() - seen.timestamp_millis() < DEVICE_ONLINE_MS)
}

/// Per runtime: the harnesses that can run there by name, the installed ones
/// signed in neither there nor through an account, and the catalog harnesses
/// it lacks that it can install. A harness that cannot tell whether it is
/// signed in counts as signed in.
pub fn runtime_harness_summaries(runtimes: &[RuntimeView], with_accounts: &BTreeSet<String>) -> BTreeMap<String, RuntimeHarnessSummary> {
    let catalog = harness_catalog();
    runtimes
        .iter()
        .map(|runtime| {
            let reported: Vec<&Value> = runtime.capabilities.get("harnesses").and_then(Value::as_array).map(|list| list.iter().collect()).unwrap_or_default();
            let installed: Vec<&Value> = reported
                .iter()
                .copied()
                .filter(|harness| {
                    autopilot_contracts::js::truthy(harness.get("installed")) && harness.get("status").and_then(Value::as_str) == Some("ready") && harness.get("name").is_some_and(Value::is_string)
                })
                .collect();
            let id_of = |harness: &Value| harness.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
            let name_of = |harness: &Value| harness.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
            let signed_out = |harness: &Value| harness.get("signedIn") == Some(&Value::Bool(false)) && !with_accounts.contains(&id_of(harness));
            let summary = RuntimeHarnessSummary {
                ready: installed.iter().filter(|harness| !signed_out(harness)).map(|harness| name_of(harness)).collect(),
                installable: if reported.is_empty() {
                    Vec::new()
                } else {
                    catalog
                        .iter()
                        .filter(|spec| (spec.npm_package.is_some() || spec.install_script.is_some()) && !installed.iter().any(|harness| id_of(harness) == spec.id))
                        .map(|spec| InstallableHarnessRef { harness_id: spec.id.clone(), name: spec.name.clone() })
                        .collect()
                },
                sign_in: Some(installed.iter().filter(|harness| signed_out(harness)).map(|harness| InstallableHarnessRef { harness_id: id_of(harness), name: name_of(harness) }).collect()),
            };
            (runtime.id.clone(), summary)
        })
        .collect()
}

/// A stored envelope, or `None` when it is not the native app's ciphertext.
pub fn stored_ciphertext(value: &Value) -> Option<CredentialCiphertext> {
    serde_json::from_value::<CredentialCiphertext>(value.clone()).ok().filter(CredentialCiphertext::valid)
}

/// Everything a vault-key rotation must re-encrypt, as ciphertext, and who holds the key now.
pub async fn rotation(db: &PgPool) -> anyhow::Result<VaultRotationView> {
    refresh_harness_registry(db).await?;
    let credentials: Vec<(String, String, String, String, Value)> = sqlx::query_as(
        "select hc.id, hc.profile_id, hp.name as profile_name, hc.kind, hc.ciphertext
           from harness_credentials hc
           join harness_profiles hp on hp.id = hc.profile_id
          order by hc.harness_id, hc.kind, hp.name",
    )
    .fetch_all(db)
    .await?;
    let brokers: Vec<(String, String, String, Value)> = sqlx::query_as(
        "select id, harness_id, display_name, ciphertext from broker_accounts
          where status <> 'revoked' and ciphertext is not null order by id",
    )
    .fetch_all(db)
    .await?;
    let grants: Vec<(String, Value)> =
        sqlx::query_as("select id, ciphertext from access_grants where ciphertext is not null order by id").fetch_all(db).await?;
    Ok(VaultRotationView {
        credentials: credentials
            .into_iter()
            .filter_map(|(id, profile_id, profile_name, kind, value)| {
                let spec = credential_spec_for_kind(&kind)?;
                Some(VaultRotationCredential {
                    id,
                    profile_id,
                    profile_name,
                    harness_name: harness_name(&spec.harness_id),
                    harness_id: spec.harness_id,
                    kind: spec.kind,
                    ciphertext: stored_ciphertext(&value)?,
                })
            })
            .collect(),
        broker_accounts: brokers
            .into_iter()
            .filter_map(|(id, harness_id, display_name, value)| {
                Some(VaultRotationBrokerAccount { id, harness_id, display_name, ciphertext: stored_ciphertext(&value)? })
            })
            .collect(),
        project_files: project_vault::rotation_project_files(db).await?,
        access_grants: grants.into_iter().filter_map(|(id, value)| Some(VaultRotationAccessGrant { id, ciphertext: stored_ciphertext(&value)? })).collect(),
        recipients: vault(db)
            .await?
            .map(|vault| vault.recipients)
            .unwrap_or_default()
            .into_iter()
            .map(|recipient| VaultRotationRecipientRef { kind: recipient.kind, id: recipient.id, fingerprint: recipient.fingerprint })
            .collect(),
    })
}

/// The Settings screen: credentials, devices and computers, the vault and its ledger.
pub async fn settings(db: &PgPool) -> anyhow::Result<VaultSettingsView> {
    let vault = vault(db).await?;
    let credentials = credentials(db).await?;
    let runtimes = runtimes::list(db).await?;
    let devices = client_devices::list(db).await?;
    let audit = audit(db, 100).await?;
    let with_accounts = accounts::harnesses_with_accounts(db).await?;
    let now = Utc::now();
    let mut keys: Vec<VaultDeviceView> = runtimes
        .iter()
        .map(|runtime| VaultDeviceView {
            kind: VaultRecipientKind::Runtime,
            id: runtime.id.clone(),
            name: if runtime.name.is_empty() { runtime.id.clone() } else { runtime.name.clone() },
            host: runtime.host.clone(),
            os: runtime.os.clone(),
            arch: runtime.arch.clone(),
            machine_id: runtime.machine_id.clone(),
            public_key: runtime.public_key.clone(),
            fingerprint: runtime.fingerprint.clone(),
            approval_state: runtime.approval_state,
            approved_by: runtime.approved_by.clone(),
            approved_at: runtime.approved_at.clone(),
            removed_at: runtime.removed_at.clone(),
            online: runtime.status == RuntimeStatus::Online,
            last_seen: runtime.last_seen.clone(),
            created_at: runtime.created_at.clone(),
            wrapped: wrapped(vault.as_ref(), VaultRecipientKind::Runtime, &runtime.id, runtime.fingerprint.as_deref()),
        })
        .collect();
    keys.extend(devices.into_iter().map(|device| VaultDeviceView {
        online: device_online(device.last_seen.as_deref(), now),
        wrapped: wrapped(vault.as_ref(), VaultRecipientKind::Device, &device.id, device.fingerprint.as_deref()),
        ..device
    }));
    let computers = group_computers(&keys, &runtime_harness_summaries(&runtimes, &with_accounts));
    Ok(VaultSettingsView { vault, credentials, devices: keys, computers, audit })
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::runtime_identity::RuntimeApprovalState;

    fn harness(id: &str, name: &str, signed_in: Option<bool>) -> Value {
        let mut harness = json!({ "id": id, "name": name, "installed": true, "status": "ready" });
        if let Some(signed_in) = signed_in {
            harness["signedIn"] = json!(signed_in);
        }
        harness
    }

    fn summary(harnesses: Vec<Value>, accounts: &[&str]) -> RuntimeHarnessSummary {
        crate::plugins::register_builtin_harnesses();
        let runtime = RuntimeView {
            id: "rt_1".into(),
            name: String::new(),
            host: None,
            machine_id: None,
            os: None,
            arch: None,
            status: RuntimeStatus::Offline,
            last_seen: None,
            created_at: String::new(),
            capabilities: json!({ "harnesses": harnesses }).as_object().unwrap().clone(),
            active_runs: 0,
            max_concurrent: 1,
            max_concurrent_setting: None,
            public_key: None,
            fingerprint: None,
            approval_state: RuntimeApprovalState::Pending,
            approved_by: None,
            approved_at: None,
            key_changed_at: None,
            rejected_at: None,
            removed_at: None,
        };
        let accounts: BTreeSet<String> = accounts.iter().map(|id| id.to_string()).collect();
        runtime_harness_summaries(&[runtime], &accounts).remove("rt_1").unwrap()
    }

    #[test]
    fn an_installed_harness_with_no_sign_in_and_no_account_needs_a_sign_in_not_an_install() {
        let summary = summary(vec![harness("claude", "Claude Code", None), harness("grok", "Grok Build", Some(false))], &[]);
        assert_eq!(summary.ready, ["Claude Code"], "a harness that cannot tell stays ready");
        assert_eq!(summary.sign_in.unwrap().iter().map(|item| item.harness_id.as_str()).collect::<Vec<_>>(), ["grok"]);
        assert!(!summary.installable.iter().any(|item| item.harness_id == "grok"));
    }

    #[test]
    fn an_account_covers_every_runtime_and_a_signed_in_cli_is_ready() {
        let with_account = summary(vec![harness("grok", "Grok Build", Some(false))], &["grok"]);
        assert_eq!(with_account.ready, ["Grok Build"]);
        assert!(with_account.sign_in.unwrap().is_empty());
        assert_eq!(summary(vec![harness("grok", "Grok Build", Some(true))], &[]).ready, ["Grok Build"]);
    }

    #[test]
    fn a_harness_with_the_vendors_installer_script_is_installable_where_it_is_missing() {
        let summary = summary(vec![harness("claude", "Claude Code", None)], &[]);
        assert!(summary.installable.iter().any(|item| item.harness_id == "grok"), "Grok installs with x.ai's script");
    }
}
