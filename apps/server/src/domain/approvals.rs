//! The operator's decisions about a key that may hold the vault: a runtime
//! (a worker computer) or a client device (the native app). Approving trusts
//! the key; rejecting or removing it deletes its wrapped copy of the vault
//! key at once. Every decision is audited.

use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::domain::settings_audit::{self, AuditInput};
use crate::stream;

#[derive(Clone, Copy, PartialEq)]
pub enum Decision {
    Approve,
    Reject,
    Remove,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Subject {
    Runtime,
    Device,
}

impl Subject {
    fn kind(self) -> &'static str {
        match self {
            Subject::Runtime => "runtime",
            Subject::Device => "device",
        }
    }

    fn update(self, decision: Decision) -> &'static str {
        match (self, decision) {
            (Subject::Runtime, Decision::Approve) => {
                "update runtimes set approval_state = 'approved', approved_by = $2, approved_at = now(),
                        rejected_at = null, removed_at = null, key_changed_at = null, legacy_unclaimed = false
                  where id = $1"
            }
            (Subject::Runtime, Decision::Reject) => {
                "update runtimes set approval_state = 'rejected', approved_by = null, approved_at = null,
                        rejected_at = now(), legacy_unclaimed = false
                  where id = $1"
            }
            (Subject::Runtime, Decision::Remove) => {
                "update runtimes set approval_state = 'removed', approved_by = null, approved_at = null,
                        removed_at = now(), legacy_unclaimed = false
                  where id = $1"
            }
            (Subject::Device, Decision::Approve) => {
                "update client_devices set approval_state = 'approved', approved_by = $2, approved_at = now(),
                        rejected_at = null, removed_at = null
                  where id = $1"
            }
            (Subject::Device, Decision::Reject) => {
                "update client_devices set approval_state = 'rejected', approved_by = null, approved_at = null,
                        rejected_at = now(), removed_at = null
                  where id = $1"
            }
            (Subject::Device, Decision::Remove) => {
                "update client_devices set approval_state = 'removed', approved_by = null, approved_at = null,
                        removed_at = now()
                  where id = $1"
            }
        }
    }

    fn lookup(self) -> &'static str {
        match self {
            Subject::Runtime => "select name, fingerprint, null::text as os from runtimes where id = $1",
            Subject::Device => "select name, fingerprint, os from client_devices where id = $1",
        }
    }
}

/// Record one decision, and publish `notice` (a stream bridge message) in the
/// same transaction. `false` when there is no such runtime or device.
pub async fn decide(db: &PgPool, subject: Subject, id: &str, decision: Decision, actor: &str, notice: Option<&Value>) -> sqlx::Result<bool> {
    let Some(row) = sqlx::query(subject.lookup()).bind(id).fetch_optional(db).await? else {
        return Ok(false);
    };
    let name: Option<String> = row.try_get("name")?;
    let fingerprint: Option<String> = row.try_get("fingerprint")?;
    // A runtime's label is its stored name, even an empty one; a device without a name is its id.
    let label = match (subject, name) {
        (Subject::Runtime, Some(name)) => name,
        (Subject::Device, Some(name)) if !name.is_empty() => name,
        _ => id.to_string(),
    };
    let detail: Value = match subject {
        Subject::Runtime => json!({ "fingerprint": fingerprint }),
        Subject::Device => json!({ "fingerprint": fingerprint, "os": row.try_get::<Option<String>, _>("os")? }),
    };
    let mut tx = db.begin().await?;
    let mut update = sqlx::query(subject.update(decision)).bind(id);
    if decision == Decision::Approve {
        update = update.bind(actor);
    }
    update.execute(&mut *tx).await?;
    if decision != Decision::Approve {
        sqlx::query("delete from credential_vault_recipients where recipient_kind = $1 and recipient_id = $2")
            .bind(subject.kind())
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let verb = match decision {
        Decision::Approve => "approve",
        Decision::Reject => "reject",
        Decision::Remove => "revoke",
    };
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: &format!("{}.{verb}", subject.kind()),
            subject_kind: subject.kind(),
            subject_id: id,
            subject_label: &label,
            actor_id: actor,
            detail,
        },
    )
    .await?;
    if let Some(message) = notice {
        stream::publish(&mut tx, message).await?;
    }
    tx.commit().await?;
    Ok(true)
}
