//! The PM's playbook writes: proposed like any action, applied into the project's settings with the PM's mark and history.

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::planning_actions::thrown;
use crate::domain::project_playbook::{apply_pm_update, entry_current, playbook_state, pm_overwrites, PmSource};
use crate::stream;

async fn stored(db: &PgPool, project_id: &str) -> Result<Value> {
    let configuration: Option<Value> =
        sqlx::query_scalar("select configuration from projects where id = $1")
            .bind(project_id)
            .fetch_optional(db)
            .await?
            .flatten();
    Ok(configuration
        .map(|value| stored_json(&value))
        .unwrap_or(Value::Null))
}

pub async fn repository_names(db: &PgPool, project_id: &str) -> Result<Vec<String>> {
    Ok(
        sqlx::query_scalar("select name from repos where project_id = $1 order by name")
            .bind(project_id)
            .fetch_all(db)
            .await?,
    )
}

pub async fn state(db: &PgPool, project_id: &str) -> Result<Value> {
    Ok(playbook_state(
        &stored(db, project_id).await?,
        &repository_names(db, project_id).await?,
    ))
}

/// The hand-written entries a proposal would replace; a refusal when it holds a credential value or no entry.
pub async fn overwrites(
    db: &PgPool,
    project_id: &str,
    action: &Map<String, Value>,
) -> Result<(Vec<String>, Vec<Value>)> {
    let configuration = stored(db, project_id).await?;
    let fields = pm_overwrites(Some(&configuration), action).map_err(thrown)?;
    let replaced = fields.iter().map(|field| json!({ "field": field, "text": entry_current(&configuration, field) })).collect();
    Ok((fields, replaced))
}

pub async fn save(
    db: &PgPool,
    project_id: &str,
    turn_id: &str,
    reason: &str,
    action: &Map<String, Value>,
) -> Result<Value> {
    let approved: Vec<String> = action
        .get("overwrites")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let configuration = stored(db, project_id).await?;
    let names = repository_names(db, project_id).await?;
    let source = PmSource {
        turn_id,
        at: &js::now_iso(),
        note: reason,
    };
    let update = match apply_pm_update(Some(&configuration), action, &names, &approved, &source) {
        Ok(update) => update,
        Err(error) => return Ok(json!({ "ok": false, "error": error })),
    };
    let mut tx = db.begin().await?;
    sqlx::query("update projects set configuration = $2::jsonb, updated_at = now() where id = $1")
        .bind(project_id)
        .bind(&update.configuration)
        .execute(&mut *tx)
        .await?;
    stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    let message = if update.changed.is_empty() {
        "The playbook already had these entries.".to_string()
    } else {
        format!("Saved the playbook's {} into the project settings. Every later run starts with it, and the user sees what changed and when.", update.changed.join(", "))
    };
    Ok(json!({ "ok": true, "result": { "changed": update.changed, "message": message } }))
}
