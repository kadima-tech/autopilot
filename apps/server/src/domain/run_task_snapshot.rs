//! The ticket and context a workstream's latest run started from, set against
//! the ticket as it is now. Port of `workstreamTaskSnapshot` in
//! `apps/api/src/domain/run-task-snapshot.ts`; capturing a snapshot stays there
//! with the run start.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};

use crate::domain::project_tasks::get_project_task_view;

/// `run.error_code` of a run that could not start without its design.
const DESIGN_MISSING: &str = "design_missing";

/// What identifies a ticket's content: its title, description and pinned spec.
fn fingerprint(ticket: &Value) -> String {
    let content = json!([ticket["title"], ticket["objective"], ticket["designSpec"].get("versionId").cloned().unwrap_or(Value::Null)]);
    Sha256::digest(content.to_string().as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A jsonb column as its read model; malformed or absent values are null, never guessed.
fn stored(value: Option<Value>) -> Value {
    match value {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(value @ (Value::Object(_) | Value::Array(_))) => value,
        _ => Value::Null,
    }
}

/// `{ runId, runStatus, taskId, snapshot, current, changed, context, designMissing, contextState }`.
/// Never substitutes live state for a missing snapshot.
pub async fn workstream_task_snapshot(db: &PgPool, workstream_id: &str) -> anyhow::Result<Value> {
    let run = sqlx::query(
        "select r.id, r.status, r.error, r.error_code, r.task_snapshot, r.context_snapshot, w.project_task_id
           from workstreams w
           left join runs r on r.workstream_id = w.id
          where w.id = $1
          order by r.created_at desc, r.attempt desc limit 1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let text = |column: &str| -> sqlx::Result<Option<String>> { run.as_ref().map_or(Ok(None), |row| row.try_get(column)) };
    let json_column = |column: &str| -> sqlx::Result<Value> { Ok(stored(run.as_ref().map(|row| row.try_get::<Option<Value>, _>(column)).transpose()?.flatten())) };
    let snapshot = json_column("task_snapshot")?;
    let context = json_column("context_snapshot")?;
    let task_id = match text("project_task_id")? {
        Some(id) => Value::String(id),
        None => snapshot.get("taskId").cloned().unwrap_or(Value::Null),
    };
    let current = match task_id.as_str().filter(|id| !id.is_empty()) {
        Some(id) => get_project_task_view(db, id).await?,
        None => None,
    };
    let run_id = text("id")?;
    let status = text("status")?;
    let changed = !snapshot.is_null() && current.as_ref().is_none_or(|current| snapshot.get("fingerprint") != Some(&Value::String(fingerprint(current))));
    let context_state = if !context.is_null() {
        "captured"
    } else if run_id.is_none() {
        "none"
    } else if matches!(status.as_deref(), Some("queued" | "pending_approval")) {
        "pending"
    } else {
        "missing"
    };
    let design_missing = (text("error_code")?.as_deref() == Some(DESIGN_MISSING)).then(|| text("error")).transpose()?.map(Option::unwrap_or_default);
    Ok(json!({
        "runId": run_id,
        "runStatus": status,
        "taskId": task_id,
        "snapshot": snapshot,
        "current": current.map(|current| json!({ "id": current["id"], "projectId": current["projectId"], "title": current["title"] })),
        "changed": changed,
        "context": context,
        "designMissing": design_missing,
        "contextState": context_state,
    }))
}
