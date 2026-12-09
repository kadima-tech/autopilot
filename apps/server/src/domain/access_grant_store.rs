//! Environment access grants as stored rows and their views. Port of
//! `apps/plugin-host/src/domain/access-grant-store.ts`; no view carries ciphertext.
//! `mapGrant` and `loadGrantRow` stay in TypeScript too, for the agent's
//! access tools and the setup writes that still run there.

use autopilot_contracts::access_grants::{access_grant_state_labels, AccessGrantView, AccessSetupStep};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, PgPool, Row};

use crate::db::{iso, iso_opt, stored_json};

fn parse_steps(value: Option<Value>) -> Vec<AccessSetupStep> {
    let Some(Value::Array(items)) = value.as_ref().map(stored_json) else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let step = item.as_object()?;
            Some(AccessSetupStep {
                id: step.get("id")?.as_str()?.to_string(),
                owner: step.get("owner").and_then(Value::as_str).unwrap_or("You").to_string(),
                text: step.get("text")?.as_str()?.to_string(),
                kind: if step.get("kind").and_then(Value::as_str) == Some("credential") { "credential" } else { "manual" },
                done: step.get("done") == Some(&Value::Bool(true)),
            })
        })
        .collect()
}

pub fn map_grant(row: &PgRow) -> sqlx::Result<AccessGrantView> {
    let state: String = row.try_get("state")?;
    Ok(AccessGrantView {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        environment: row.try_get("environment")?,
        kind: row.try_get("kind")?,
        identity: row.try_get("identity")?,
        state_label: access_grant_state_labels().get(state.as_str()).map_or_else(|| state.clone(), |label| label.to_string()),
        state,
        setup_mode: row.try_get("setup_mode")?,
        setup: parse_steps(row.try_get("setup")?),
        approved_by: row.try_get("approved_by")?,
        approved_at: iso_opt(row.try_get("approved_at")?),
        last_used_at: iso_opt(row.try_get("last_used_at")?),
        revoked_at: iso_opt(row.try_get("revoked_at")?),
        created_at: iso(row.try_get("created_at")?),
    })
}

pub async fn load_grant_row(db: impl PgExecutor<'_>, id: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select * from access_grants where id = $1").bind(id).fetch_optional(db).await
}

pub async fn list_grants(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<AccessGrantView>> {
    let rows = sqlx::query("select * from access_grants where project_id = $1 order by created_at asc, id asc")
        .bind(project_id)
        .fetch_all(db)
        .await?;
    rows.iter().map(map_grant).collect()
}
