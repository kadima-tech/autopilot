//! An agent's retained access to an external environment: revoking a grant,
//! storing its issued credential and completing a setup step. Port of
//! `revokeAccess`, `storeAccessCredential` and `completeSetupStep` in
//! `apps/api/src/domain/access-grants.ts`. Finishing setup closes the run's
//! "Verify setup" approvals, appending `approval.resolved` with the
//! workstream's projection. The agent's access tools and the approval
//! decisions stay in TypeScript, with `settleSetup`, which they call too.

use anyhow::Result;
use autopilot_contracts::access_grants::{remaining_setup_steps, AccessGrantView, AccessSetupStep};
use autopilot_contracts::harness_credentials::is_credential_ciphertext;
use autopilot_contracts::js;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::db::stored_json;
use crate::domain::access_grant_store::{load_grant_row, map_grant};
use crate::domain::settings_audit::{self, AuditInput, SETTINGS_ACTOR};
use crate::domain::store::append_workstream;
use crate::domain::vault::INSTALL_VAULT_ID;

/// Revoke through the vault: the ciphertext is deleted, so no later run can read. `None` for an unknown grant.
pub async fn revoke_access(db: &PgPool, grant_id: &str) -> sqlx::Result<Option<AccessGrantView>> {
    let mut tx = db.begin().await?;
    let Some(row) = load_grant_row(&mut *tx, grant_id).await? else { return Ok(None) };
    let grant = map_grant(&row)?;
    if grant.state == "revoked" {
        return Ok(Some(grant));
    }
    sqlx::query("update access_grants set state = 'revoked', ciphertext = null, revoked_at = now(), updated_at = now() where id = $1")
        .bind(grant_id)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, "access.revoke", &grant).await?;
    let revoked = load_grant_row(&mut *tx, grant_id).await?.map(|row| map_grant(&row)).transpose()?;
    tx.commit().await?;
    Ok(revoked)
}

async fn audit(tx: &mut PgConnection, action: &str, grant: &AccessGrantView) -> sqlx::Result<()> {
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action,
            subject_kind: "credential",
            subject_id: &grant.id,
            subject_label: &format!("{} · {}", grant.identity, grant.environment),
            actor_id: SETTINGS_ACTOR,
            detail: json!({}),
        },
    )
    .await
}

async fn load_grant(tx: &mut PgConnection, grant_id: &str) -> sqlx::Result<AccessGrantView> {
    let row = load_grant_row(&mut *tx, grant_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    map_grant(&row)
}

async fn update_steps(tx: &mut PgConnection, grant_id: &str, steps: &[AccessSetupStep]) -> Result<()> {
    sqlx::query("update access_grants set setup = $2::jsonb, updated_at = now() where id = $1")
        .bind(grant_id)
        .bind(serde_json::to_value(steps)?)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Setup finished by itself: the "Verify setup" cards have nothing left to ask.
async fn close_setup_followups(tx: &mut PgConnection, grant_id: &str) -> Result<()> {
    let pending = sqlx::query("select * from approvals where action = 'access_followup' and status = 'pending'").fetch_all(&mut *tx).await?;
    for approval in pending {
        let scope = stored_json(&approval.try_get::<Value, _>("scope")?);
        if scope.get("grantId").and_then(Value::as_str) != Some(grant_id) || scope.get("next").and_then(Value::as_str) != Some("verify_setup") {
            continue;
        }
        let approval_id: String = approval.try_get("id")?;
        sqlx::query("update approvals set status = 'approved', note = 'Setup verified', resolved_at = now(), resolved_by = 'system' where id = $1")
            .bind(&approval_id)
            .execute(&mut *tx)
            .await?;
        let payload = json!({ "approvalId": approval_id, "decision": "approved", "note": "Setup verified" });
        append_workstream(tx, &approval.try_get::<String, _>("workstream_id")?, &[("approval.resolved", payload)], "system").await?;
    }
    Ok(())
}

/// A grant is ready only when every step, including the credential, is done.
async fn settle_setup(tx: &mut PgConnection, grant_id: &str) -> Result<AccessGrantView> {
    let grant = load_grant(tx, grant_id).await?;
    if grant.state != "setup_pending" || !remaining_setup_steps(&grant.setup).is_empty() {
        return Ok(grant);
    }
    sqlx::query("update access_grants set state = 'ready', updated_at = now() where id = $1").bind(grant_id).execute(&mut *tx).await?;
    audit(tx, "access.ready", &grant).await?;
    close_setup_followups(tx, grant_id).await?;
    Ok(load_grant(tx, grant_id).await?)
}

/// The user marks a manual step they performed (a merged PR, a console step).
pub async fn complete_setup_step(db: &PgPool, grant_id: &str, step_id: &str) -> Result<Result<AccessGrantView, String>> {
    let mut tx = db.begin().await?;
    let Some(row) = load_grant_row(&mut *tx, grant_id).await? else { return Ok(Err("Unknown access grant".into())) };
    let grant = map_grant(&row)?;
    if grant.state != "setup_pending" {
        return Ok(Err("This grant is not waiting for setup".into()));
    }
    let Some(step) = grant.setup.iter().find(|candidate| candidate.id == step_id) else { return Ok(Err("Unknown setup step".into())) };
    // The credential step is satisfied by the vault, never by a claim.
    if step.kind == "credential" {
        return Ok(Err("Store the credential in the vault to finish this step".into()));
    }
    let steps: Vec<AccessSetupStep> =
        grant.setup.iter().map(|step| AccessSetupStep { done: step.done || step.id == step_id, ..step.clone() }).collect();
    update_steps(&mut tx, grant_id, &steps).await?;
    let settled = settle_setup(&mut tx, grant_id).await?;
    tx.commit().await?;
    Ok(Ok(settled))
}

/// Store the issued credential for one grant: the native app's ciphertext
/// under the vault key, never plaintext.
pub async fn store_access_credential(db: &PgPool, grant_id: &str, ciphertext: &Value) -> Result<Result<AccessGrantView, String>> {
    let mut tx = db.begin().await?;
    let Some(row) = load_grant_row(&mut *tx, grant_id).await? else { return Ok(Err("Unknown access grant".into())) };
    let grant = map_grant(&row)?;
    if grant.state != "setup_pending" && grant.state != "ready" {
        return Ok(Err("Approve the agent identity before storing its credential".into()));
    }
    if !is_credential_ciphertext(ciphertext) {
        return Ok(Err("The credential must be the native app's ciphertext envelope".into()));
    }
    let vault: Option<String> = sqlx::query_scalar("select id from credential_vaults where id = $1").bind(INSTALL_VAULT_ID).fetch_optional(&mut *tx).await?;
    let Some(vault_id) = vault else { return Ok(Err("Create the vault in the native app before storing a credential".into())) };
    sqlx::query("update access_grants set ciphertext = $2::jsonb, vault_id = $3, updated_at = now() where id = $1")
        .bind(grant_id)
        .bind(ciphertext)
        .bind(vault_id)
        .execute(&mut *tx)
        .await?;
    let steps: Vec<AccessSetupStep> =
        grant.setup.iter().map(|step| AccessSetupStep { done: step.done || step.kind == "credential", ..step.clone() }).collect();
    update_steps(&mut tx, grant_id, &steps).await?;
    let rotated = js::truthy(row.try_get::<Option<Value>, _>("ciphertext")?.as_ref());
    audit(&mut tx, if rotated { "access.credential.rotate" } else { "access.credential.store" }, &grant).await?;
    let settled = settle_setup(&mut tx, grant_id).await?;
    tx.commit().await?;
    Ok(Ok(settled))
}
