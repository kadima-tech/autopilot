//! An agent's retained access to an external environment: revoking a grant.
//! Port of `revokeAccess` in `apps/api/src/domain/access-grants.ts`. The rest
//! of that module stays in TypeScript: the agent's access tools and approval
//! decisions run there, and storing a credential or completing a setup step
//! can resolve a run's "Verify setup" approval, which appends to the
//! workstream's event log (a projection this server does not write yet).

use autopilot_contracts::access_grants::AccessGrantView;
use sqlx::PgPool;

use crate::domain::access_grant_store::{load_grant_row, map_grant};
use crate::domain::settings_audit::{self, AuditInput, SETTINGS_ACTOR};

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
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: "access.revoke",
            subject_kind: "credential",
            subject_id: grant_id,
            subject_label: &format!("{} · {}", grant.identity, grant.environment),
            actor_id: SETTINGS_ACTOR,
            detail: serde_json::json!({}),
        },
    )
    .await?;
    let revoked = load_grant_row(&mut *tx, grant_id).await?.map(|row| map_grant(&row)).transpose()?;
    tx.commit().await?;
    Ok(revoked)
}
