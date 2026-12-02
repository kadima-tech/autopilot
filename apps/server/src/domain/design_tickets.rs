//! Skipping a ticket's design gate (`projectTask.skipDesign`). Port of
//! `skipDesignGate` in `apps/api/src/domain/design-tickets.ts`. Turning the
//! gate back on stays there: it links a design ticket through the project's
//! workflow.

use autopilot_contracts::commands::ProjectTaskSkipDesign;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::domain::project_task_start::blocked_by_design;
use crate::stream;

/// Only a feature that is actually blocked can be skipped, so an approved or
/// pinned design is never overwritten; the design ticket and review stay.
pub async fn skip_design_gate(db: &PgPool, input: &ProjectTaskSkipDesign, actor: &str) -> sqlx::Result<Result<Value, String>> {
    let mut tx = db.begin().await?;
    let Some(task) = sqlx::query("select * from project_tasks where id = $1 for update").bind(&input.task_id).fetch_optional(&mut *tx).await? else {
        return Ok(Err("Unknown planning task".into()));
    };
    if task.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("design_skipped_at")?.is_some() {
        return Ok(Err("The design pass is already skipped.".into()));
    }
    if !blocked_by_design(&mut tx, &task).await? {
        return Ok(Err("This ticket is not blocked by design, so there is nothing to skip.".into()));
    }
    sqlx::query(
        "update project_tasks
            set design_skipped_at = now(), design_skipped_by = $2, design_skip_reason = $3, updated_at = now()
          where id = $1",
    )
    .bind(&input.task_id)
    .bind(actor)
    .bind(&input.reason)
    .execute(&mut *tx)
    .await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "taskId": input.task_id })))
}

// Placeholder: the board branch ports this migration.
pub async fn ensure_legacy_design_reviews_migrated(_db: &PgPool) -> anyhow::Result<()> {
    Ok(())
}
