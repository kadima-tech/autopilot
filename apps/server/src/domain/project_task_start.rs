//! Whether a feature ticket is still blocked by its linked design ticket.
//! Port of `projectTaskDesignBlock` in `apps/api/src/domain/project-task-start.ts`,
//! which stays there too: the board's start path still calls it.

use autopilot_contracts::js;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, Row};

/// A recorded design skip on a ticket row (`designSkipFromRow`), or null.
pub fn design_skip_from_row(row: &Map<String, Value>) -> Value {
    let Some(at) = row.get("design_skipped_at").filter(|at| !at.is_null()) else { return Value::Null };
    let text = |key: &str| js::to_string(row.get(key)).unwrap_or_default();
    json!({ "reason": text("design_skip_reason"), "skippedBy": text("design_skipped_by"), "skippedAt": at })
}

/// Only an existing, non-cancelled design ticket blocks, until its review is
/// approved, handed off or pins a spec, or the feature carries the spec or a skip.
pub async fn blocked_by_design(db: &mut PgConnection, task: &sqlx::postgres::PgRow) -> sqlx::Result<bool> {
    let kind: Option<String> = task.try_get("kind")?;
    if kind.as_deref().unwrap_or("feature") == "design" {
        return Ok(false);
    }
    let spec: Option<String> = task.try_get("design_spec_version_id")?;
    if spec.is_some_and(|spec| !js::trim(&spec).is_empty()) {
        return Ok(false);
    }
    if task.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("design_skipped_at")?.is_some() {
        return Ok(false);
    }
    let task_id: String = task.try_get("id")?;
    let Some(design) = sqlx::query(
        "select id, status from project_tasks where kind = 'design' and design_for_task_id = $1 order by created_at asc limit 1",
    )
    .bind(&task_id)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(false);
    };
    if design.try_get::<String, _>("status")? == "cancelled" {
        return Ok(false);
    }
    let review = sqlx::query(
        "select status, pinned_spec_version_id from design_reviews
          where project_task_id = $1 or design_for_task_id = $2
          order by updated_at desc limit 1",
    )
    .bind(design.try_get::<String, _>("id")?)
    .bind(&task_id)
    .fetch_optional(&mut *db)
    .await?;
    let Some(review) = review else { return Ok(true) };
    if review.try_get::<Option<String>, _>("pinned_spec_version_id")?.is_some() {
        return Ok(false);
    }
    let status: Option<String> = review.try_get("status")?;
    Ok(!matches!(status.as_deref().unwrap_or("in_progress"), "approved" | "handed_off"))
}
