//! Per-device runtime identity: the database half of `runtime-identity.ts`.
//! The state machine is `autopilot_contracts::runtime_identity`; this records
//! one hello's key on the runtime row and says whether the socket may take
//! leases.
//!
//! The TypeScript copy (`claimRuntimeIdentity`) stays for the TypeScript
//! worker hub, which still answers hellos with `AUTOPILOT_WORKER_HUB=typescript`.

use autopilot_contracts::runtime_identity::{
    normalize_runtime_public_key, runtime_fingerprint, runtime_identity_after_hello, RuntimeApprovalState,
    RuntimeIdentityOutcome, RuntimeIdentityRecord,
};
use autopilot_contracts::js;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::domain::ids::random_uuid;

pub struct HelloDetails<'a> {
    pub runtime_id: &'a str,
    pub name: &'a str,
    pub host: &'a str,
    pub os: &'a str,
    pub arch: &'a str,
    pub public_key: Option<&'a Value>,
    pub fingerprint: Option<&'a Value>,
}

pub struct IdentityClaim {
    pub state: RuntimeApprovalState,
    pub fingerprint: Option<String>,
    pub key_changed: bool,
    /// Only an approved key may be admitted to lease dispatch.
    pub approved: bool,
    /// One line for the log; says why a pending runtime is not leased.
    pub log: Option<String>,
}

/// `runtimeIdentityFromRow`.
fn identity_from_row(row: &PgRow) -> sqlx::Result<RuntimeIdentityRecord> {
    let state: Option<String> = row.try_get("approval_state")?;
    Ok(RuntimeIdentityRecord {
        public_key: row.try_get("public_key")?,
        fingerprint: row.try_get("fingerprint")?,
        approval_state: state.as_deref().and_then(RuntimeApprovalState::parse).unwrap_or_default(),
        legacy_unclaimed: row.try_get::<Option<bool>, _>("legacy_unclaimed")?.unwrap_or(false),
    })
}

/// Record one hello's identity (`claimRuntimeIdentity`). `Err` carries why
/// the device is refused; `runtime` is its row before the hello, if any.
pub async fn claim_runtime_identity(
    db: &PgPool,
    runtime: Option<&PgRow>,
    hello: &HelloDetails<'_>,
) -> anyhow::Result<Result<IdentityClaim, String>> {
    let id = hello.runtime_id;
    let existing = runtime.map(identity_from_row).transpose()?;
    let legacy = existing.as_ref().is_some_and(|row| row.legacy_unclaimed && row.public_key.as_deref().is_none_or(str::is_empty));
    if !js::truthy(hello.public_key) && legacy {
        return Ok(Ok(IdentityClaim {
            state: RuntimeApprovalState::Approved,
            fingerprint: None,
            key_changed: false,
            approved: true,
            log: Some(format!(
                "runtime {id} has not presented a key yet; keeping its one-time legacy approval until the worker upgrades"
            )),
        }));
    }
    let Some(public_key) = hello.public_key.and_then(Value::as_str).and_then(normalize_runtime_public_key) else {
        return Ok(Err(format!(
            "runtime {id} must present a valid X25519 public key; the shared worker token alone cannot enroll it"
        )));
    };
    let Some(fingerprint) = runtime_fingerprint(&public_key) else {
        return Ok(Err(format!("runtime {id} presented a public key that cannot be fingerprinted")));
    };
    if hello.fingerprint.and_then(Value::as_str).map(js::trim) != Some(fingerprint.as_str()) {
        return Ok(Err(format!("runtime {id} presented a fingerprint that does not match its public key")));
    }

    let transition = runtime_identity_after_hello(existing.as_ref(), &public_key, Some(&fingerprint));
    match transition.outcome {
        RuntimeIdentityOutcome::Invalid => return Ok(Err(format!("runtime {id}: {}", transition.reason))),
        RuntimeIdentityOutcome::Rejected => {
            return Ok(Err(format!("runtime {id} was rejected in the app; its key is refused")));
        }
        _ => {}
    }

    let approved = transition.state.can_receive_leases();
    if runtime.is_none() {
        sqlx::query(
            "insert into runtimes
               (id, name, host, os, arch, capabilities, status, token, public_key, fingerprint,
                approval_state, legacy_unclaimed)
             values ($1,$2,$3,$4,$5,'{}'::jsonb,'offline',$6,$7,$8,$9,false)",
        )
        .bind(id)
        .bind(hello.name)
        .bind(hello.host)
        .bind(hello.os)
        .bind(hello.arch)
        .bind(random_uuid())
        .bind(&public_key)
        .bind(&fingerprint)
        .bind(transition.state.as_str())
        .execute(db)
        .await?;
    } else {
        let update = match transition.outcome {
            RuntimeIdentityOutcome::Grandfathered => {
                "update runtimes set public_key=$2, fingerprint=$3, approval_state='approved',
                   legacy_unclaimed=false, approved_by='grandfathered', approved_at=now(),
                   rejected_at=null, removed_at=null, key_changed_at=null
                 where id=$1"
            }
            RuntimeIdentityOutcome::KeyChanged => {
                "update runtimes set public_key=$2, fingerprint=$3, approval_state='pending',
                   legacy_unclaimed=false, approved_by=null, approved_at=null,
                   key_changed_at=now(), rejected_at=null, removed_at=null
                 where id=$1"
            }
            RuntimeIdentityOutcome::Approved => {
                "update runtimes set public_key=$2, fingerprint=$3, approval_state='approved', legacy_unclaimed=false
                 where id=$1"
            }
            _ => {
                "update runtimes set public_key=$2, fingerprint=$3, approval_state='pending', legacy_unclaimed=false
                 where id=$1"
            }
        };
        sqlx::query(update).bind(id).bind(&public_key).bind(&fingerprint).execute(db).await?;
    }

    let log = (transition.outcome != RuntimeIdentityOutcome::Approved).then(|| {
        format!(
            "runtime {id}: {}{}",
            transition.reason,
            if approved { "" } else { " — no leases until a user approves it" }
        )
    });
    Ok(Ok(IdentityClaim {
        state: transition.state,
        fingerprint: Some(fingerprint),
        key_changed: transition.key_changed,
        approved,
        log,
    }))
}
