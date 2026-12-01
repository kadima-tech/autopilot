//! Trusted client devices: the native app, which never takes a lease but may
//! receive a sealed copy of the vault key once approved. Only the public key
//! and its fingerprint are stored; a changed key is a new device.

use autopilot_contracts::commands::DeviceRegister;
use autopilot_contracts::harness_credentials::VaultRecipientKind;
use autopilot_contracts::runtime_identity::{normalize_runtime_public_key, runtime_fingerprint, RuntimeApprovalState};
use autopilot_contracts::vault_settings::VaultDeviceView;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::settings_audit::{self, AuditInput};

/// A stable id from the fingerprint, so registering the same key again is idempotent.
pub fn device_id(fingerprint: &str) -> String {
    let body = fingerprint.strip_prefix("rtfp-").unwrap_or(fingerprint);
    format!("cdev_{}", body.replace('-', "").to_lowercase())
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

fn view(row: &PgRow) -> sqlx::Result<VaultDeviceView> {
    let id: String = row.try_get("id")?;
    let state: Option<String> = row.try_get("approval_state")?;
    Ok(VaultDeviceView {
        kind: VaultRecipientKind::Device,
        name: non_empty(row.try_get("name")?).unwrap_or_else(|| id.clone()),
        id,
        host: row.try_get("host")?,
        os: row.try_get("os")?,
        arch: row.try_get("arch")?,
        machine_id: non_empty(row.try_get("machine_id")?),
        public_key: row.try_get("public_key")?,
        fingerprint: row.try_get("fingerprint")?,
        approval_state: state.as_deref().and_then(RuntimeApprovalState::parse).unwrap_or_default(),
        approved_by: row.try_get("approved_by")?,
        approved_at: iso_opt(row.try_get("approved_at")?),
        removed_at: iso_opt(row.try_get("removed_at")?),
        online: false,
        last_seen: iso_opt(row.try_get("last_seen")?),
        created_at: iso(row.try_get("created_at")?),
        wrapped: false,
    })
}

pub async fn list(db: &PgPool) -> sqlx::Result<Vec<VaultDeviceView>> {
    sqlx::query("select * from client_devices order by created_at asc").fetch_all(db).await?.iter().map(view).collect()
}

/// Record one native device. Registering the same key again keeps its
/// approval; a removed device returns as pending, and a rejected key stays
/// rejected until the operator changes that.
pub async fn register(db: &PgPool, input: &DeviceRegister) -> sqlx::Result<Result<VaultDeviceView, String>> {
    let Some(public_key) = normalize_runtime_public_key(&input.public_key) else {
        return Ok(Err("The client device did not present a valid X25519 public key".into()));
    };
    let Some(fingerprint) = runtime_fingerprint(&public_key) else {
        return Ok(Err("The client device's key could not be fingerprinted".into()));
    };
    let name = if input.name.is_empty() { "This device".to_string() } else { input.name.clone() };
    let host = non_empty(input.host.clone());
    let os = non_empty(input.os.clone());
    let arch = non_empty(input.arch.clone());
    let machine_id = non_empty(input.machine_id.clone());
    let existing: Option<Option<String>> = sqlx::query_scalar("select approval_state from client_devices where fingerprint = $1")
        .bind(&fingerprint)
        .fetch_optional(db)
        .await?;
    match existing {
        None => {
            sqlx::query(
                "insert into client_devices (id, name, host, os, arch, machine_id, public_key, fingerprint, approval_state, last_seen)
                 values ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', now())",
            )
            .bind(device_id(&fingerprint))
            .bind(&name)
            .bind(&host)
            .bind(&os)
            .bind(&arch)
            .bind(&machine_id)
            .bind(&public_key)
            .bind(&fingerprint)
            .execute(db)
            .await?;
        }
        Some(state) => {
            let next = match state.as_deref() {
                Some("removed") => RuntimeApprovalState::Pending,
                other => other.and_then(RuntimeApprovalState::parse).unwrap_or_default(),
            };
            sqlx::query(
                "update client_devices
                    set name = $2, host = $3, os = $4, arch = $5, last_seen = now(),
                        approval_state = $6,
                        approved_by = case when $6 = 'approved' then approved_by else null end,
                        approved_at = case when $6 = 'approved' then approved_at else null end,
                        removed_at = case when $6 = 'pending' then null else removed_at end,
                        machine_id = coalesce($7, machine_id)
                  where fingerprint = $1",
            )
            .bind(&fingerprint)
            .bind(&name)
            .bind(&host)
            .bind(&os)
            .bind(&arch)
            .bind(next.as_str())
            .bind(&machine_id)
            .execute(db)
            .await?;
        }
    }
    let saved = sqlx::query("select * from client_devices where fingerprint = $1").bind(&fingerprint).fetch_optional(db).await?;
    Ok(match saved {
        Some(row) => Ok(view(&row)?),
        None => Err("The client device could not be read after registering".into()),
    })
}

/// The operator's decision about one device.
#[derive(Clone, Copy)]
pub enum Decision {
    Approve,
    Reject,
    Remove,
}

/// Approve, reject or remove a device, with its audit entry. Rejecting or
/// removing one deletes its wrapped copy of the vault key at once. `false`
/// when no device has that id.
pub async fn decide(db: &PgPool, id: &str, decision: Decision, actor: &str) -> sqlx::Result<bool> {
    let Some(row) = sqlx::query("select name, fingerprint, os from client_devices where id = $1").bind(id).fetch_optional(db).await? else {
        return Ok(false);
    };
    let label = non_empty(row.try_get("name")?).unwrap_or_else(|| id.to_string());
    let fingerprint: Option<String> = row.try_get("fingerprint")?;
    let os: Option<String> = row.try_get("os")?;
    let mut tx = db.begin().await?;
    match decision {
        Decision::Approve => {
            sqlx::query(
                "update client_devices set approval_state = 'approved', approved_by = $2, approved_at = now(),
                        rejected_at = null, removed_at = null
                  where id = $1",
            )
            .bind(id)
            .bind(actor)
            .execute(&mut *tx)
            .await?;
        }
        Decision::Reject | Decision::Remove => {
            let update = if matches!(decision, Decision::Reject) {
                "update client_devices set approval_state = 'rejected', approved_by = null, approved_at = null,
                        rejected_at = now(), removed_at = null
                  where id = $1"
            } else {
                "update client_devices set approval_state = 'removed', approved_by = null, approved_at = null,
                        removed_at = now()
                  where id = $1"
            };
            sqlx::query(update).bind(id).execute(&mut *tx).await?;
            sqlx::query("delete from credential_vault_recipients where recipient_kind = 'device' and recipient_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
    }
    let action = match decision {
        Decision::Approve => "device.approve",
        Decision::Reject => "device.reject",
        Decision::Remove => "device.revoke",
    };
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action,
            subject_kind: "device",
            subject_id: id,
            subject_label: &label,
            actor_id: actor,
            detail: json!({ "fingerprint": fingerprint, "os": os }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_id_is_the_fingerprint_without_its_prefix_and_dashes() {
        assert_eq!(device_id("rtfp-AB12-cd34"), "cdev_ab12cd34");
        assert_eq!(device_id("ab-12"), "cdev_ab12");
    }
}
