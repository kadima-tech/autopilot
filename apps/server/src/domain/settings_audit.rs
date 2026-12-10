//! Rows are only ever appended.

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

pub async fn record(db: impl sqlx::PgExecutor<'_>, input: AuditInput<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "insert into settings_audit (id, action, subject_kind, subject_id, subject_label, actor_id, detail)
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(new_id("audit"))
    .bind(input.action)
    .bind(input.subject_kind)
    .bind(input.subject_id)
    .bind(js::truncate(input.subject_label, 200))
    .bind(input.actor_id)
    .bind(input.detail)
    .execute(db)
    .await?;
    Ok(())
}
