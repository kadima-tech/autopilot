//! The settings audit ledger (`settings_audit`): every approval, revocation
//! and rotation is attributable. Rows are only ever appended. The TypeScript
//! API appends to the same ledger for the writes it still makes
//! (`apps/plugin-host/src/domain/settings-audit.ts`).

use autopilot_contracts::js;
use serde_json::Value;

use crate::domain::ids::new_id;

/// The local operator: the API has no user accounts.
pub const SETTINGS_ACTOR: &str = "local-user";

pub struct AuditInput<'a> {
    pub action: &'a str,
    pub subject_kind: &'a str,
    pub subject_id: &'a str,
    pub subject_label: &'a str,
    pub actor_id: &'a str,
    pub detail: Value,
}

/// Append one entry, in the caller's transaction. It belongs to the profile
/// that owns its subject (a credential, a subscription account, an access
/// grant), else to the acting profile.
pub async fn record(db: impl sqlx::PgExecutor<'_>, input: AuditInput<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "insert into settings_audit (id, action, subject_kind, subject_id, subject_label, actor_id, detail, owner_profile_id)
         values ($1, $2, $3, $4, $5, $6, $7, coalesce(
           (select owner_profile_id from harness_credentials where id = $4),
           (select owner_profile_id from broker_accounts where id = $4),
           (select p.owner_profile_id from access_grants g join projects p on p.id = g.project_id where g.id = $4),
           $8))",
    )
    .bind(new_id("audit"))
    .bind(input.action)
    .bind(input.subject_kind)
    .bind(input.subject_id)
    .bind(js::truncate(input.subject_label, 200))
    .bind(input.actor_id)
    .bind(input.detail)
    .bind(crate::profile_scope::current())
    .execute(db)
    .await?;
    Ok(())
}
