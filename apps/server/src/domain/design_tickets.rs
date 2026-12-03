//! Design tickets: skipping a ticket's design gate (`projectTask.skipDesign`),
//! the stored intent and mode as views read them, and moving legacy reviews
//! into tickets; with `AUTOPILOT_PLUGIN_HOST=rust`, also the built-in Design
//! and Canvas containers' `design.requested` handler (`ensureDesignTicket`),
//! asking the workflow for a design ticket and turning the gate back on. Port
//! of `apps/api/src/domain/design-tickets.ts`, which keeps its copy for the
//! TypeScript callers (the design-ticket edits of `projectTask.update`, and
//! the `typescript` plugin host).

use autopilot_contracts::commands::ProjectTaskSkipDesign;
use autopilot_contracts::design_review::design_mode_definitions;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::node_row;
use crate::domain::discovery::js_text;
use crate::domain::ids::new_id;
use crate::domain::project_task_start::blocked_by_design;
use crate::stream;

#[path = "design_requests.rs"]
mod requests;
pub use requests::{clear_design_ticket, design_work_started, ensure_design_ticket, normalize_design_context, reenable_design_gate, request_design_ticket};

pub fn normalize_design_intent(value: Option<&Value>) -> &'static str {
    if value.and_then(Value::as_str) == Some("iteration") {
        "iteration"
    } else {
        "new_feature"
    }
}

pub fn normalize_design_mode(value: Option<&Value>) -> &'static str {
    let wanted = value.and_then(Value::as_str);
    design_mode_definitions().iter().map(|mode| mode.id.as_str()).find(|id| Some(*id) == wanted).unwrap_or("annotated-spec")
}

/// Reviews not yet owned by a design ticket: from before tickets, or linked to a feature.
const LEGACY_REVIEWS: &str = "from design_reviews r
  left join project_tasks t on t.id = r.project_task_id
 where r.project_task_id is null or t.kind is null or t.kind <> 'design'";

/// Run on read, so a deep link before the boot pass still sees tickets.
pub async fn ensure_legacy_design_reviews_migrated(db: &PgPool) -> anyhow::Result<()> {
    let legacy: i64 = sqlx::query_scalar(&format!("select count(*) {LEGACY_REVIEWS}")).fetch_one(db).await?;
    if legacy > 0 {
        migrate_legacy_design_reviews(db).await?;
    }
    Ok(())
}

/// A legacy review attached to a feature becomes that feature's design
/// ticket; one with no ticket gets an implementation ticket and a design
/// ticket. Idempotent: migrated rows no longer match. How many moved.
pub async fn migrate_legacy_design_reviews(db: &PgPool) -> anyhow::Result<usize> {
    let rows = sqlx::query(&format!("select r.*, t.kind as linked_kind {LEGACY_REVIEWS} order by r.created_at asc")).fetch_all(db).await?;
    for row in &rows {
        migrate_legacy_review(db, &node_row(row)).await?;
    }
    Ok(rows.len())
}

async fn task_row(db: &PgPool, id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    Ok(sqlx::query("select * from project_tasks where id = $1").bind(id).fetch_optional(db).await?.as_ref().map(node_row))
}

/// The linked ticket when it is not itself a design ticket.
async fn feature_ticket(db: &PgPool, id: Option<&Value>) -> sqlx::Result<Option<Map<String, Value>>> {
    let Some(id) = js::to_string(id) else { return Ok(None) };
    let candidate = task_row(db, &id).await?;
    Ok(candidate.filter(|task| ticket_kind(task) != "design"))
}

/// `String(row.kind ?? "feature")`.
pub fn ticket_kind(row: &Map<String, Value>) -> String {
    js::to_string(row.get("kind")).unwrap_or_else(|| "feature".to_string())
}

pub async fn next_order(db: impl sqlx::PgExecutor<'_>, status: &str) -> sqlx::Result<i32> {
    sqlx::query_scalar("select coalesce(max(sort_order), -1) + 1 from project_tasks where status = $1").bind(status).fetch_one(db).await
}

async fn migrate_legacy_review(db: &PgPool, review: &Map<String, Value>) -> anyhow::Result<()> {
    let text = |key: &str| js::to_string(review.get(key));
    let pinned = text("pinned_spec_version_id");
    let review_id = text("id").unwrap_or_default();
    let pinned_review = js::truthy(review.get("pinned_spec_version_id")).then(|| review_id.clone());
    let mut feature = feature_ticket(db, review.get("project_task_id")).await?;
    if feature.is_none() {
        feature = feature_ticket(db, review.get("handoff_project_task_id")).await?;
    }
    let feature = match feature {
        Some(feature) => feature,
        None => {
            let id = new_id("ptask");
            sqlx::query(
                "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, needs_design)
                 values ($1,$2,$3,$4,'backlog',$5,'feature',true)",
            )
            .bind(&id)
            .bind(text("project_id"))
            .bind(js::truncate(&format!("Implement design: {}", js_text(review.get("title"))), 300))
            .bind(text("brief").unwrap_or_default())
            .bind(next_order(db, "backlog").await?)
            .execute(db)
            .await?;
            task_row(db, &id).await?.ok_or_else(|| anyhow::anyhow!("the new feature ticket {id} is missing"))?
        }
    };
    let feature_id = js_text(feature.get("id"));
    let existing: Option<String> =
        sqlx::query_scalar("select id from project_tasks where kind = 'design' and design_for_task_id = $1 order by created_at asc limit 1")
            .bind(&feature_id)
            .fetch_optional(db)
            .await?;
    let design_id = match existing {
        Some(id) => id,
        None => {
            let id = new_id("ptask");
            let status = match text("status").as_deref() {
                Some("handed_off") => "done",
                Some("approved") => "in_review",
                _ => "in_progress",
            };
            sqlx::query(
                "insert into project_tasks
                   (id, project_id, title, objective, status, sort_order, kind, needs_design,
                    design_for_task_id, design_intent, design_mode, design_pack_id,
                    design_spec_version_id, design_spec_review_id)
                 values ($1,$2,$3,$4,$5,$6,'design',false,$7,$8,$9,$10,$11,$12)",
            )
            .bind(&id)
            .bind(js_text(feature.get("project_id")))
            .bind(js::truncate(&format!("Design: {}", js_text(review.get("title"))), 300))
            .bind(text("brief").unwrap_or_default())
            .bind(status)
            .bind(next_order(db, status).await?)
            .bind(&feature_id)
            .bind(normalize_design_intent(review.get("intent")))
            .bind(normalize_design_mode(review.get("mode")))
            .bind(text("pack_id"))
            .bind(&pinned)
            .bind(&pinned_review)
            .execute(db)
            .await?;
            id
        }
    };
    let implementation_id = match text("handoff_project_task_id") {
        Some(handoff) if pinned_review.is_none() => handoff,
        _ => feature_id.clone(),
    };
    sqlx::query(
        "update design_reviews
            set project_task_id = $2, design_for_task_id = $3, handoff_project_task_id = $4, updated_at = now()
          where id = $1",
    )
    .bind(&review_id)
    .bind(&design_id)
    .bind(&feature_id)
    .bind(&implementation_id)
    .execute(db)
    .await?;
    sqlx::query(
        "update project_tasks
            set needs_design = true, design_spec_version_id = coalesce($2, design_spec_version_id),
                design_spec_review_id = coalesce($3, design_spec_review_id), updated_at = now()
          where id = $1",
    )
    .bind(&feature_id)
    .bind(&pinned)
    .bind(&pinned_review)
    .execute(db)
    .await?;
    Ok(())
}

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

/// `setDesignTicketStatus`: move a design ticket to `status`, last in that column.
pub async fn set_design_ticket_status(conn: &mut sqlx::PgConnection, task_id: &str, status: &str) -> sqlx::Result<()> {
    let Some(task) = sqlx::query("select kind, status from project_tasks where id = $1").bind(task_id).fetch_optional(&mut *conn).await? else {
        return Ok(());
    };
    if task.try_get::<Option<String>, _>("kind")?.as_deref() != Some("design") || task.try_get::<Option<String>, _>("status")?.as_deref() == Some(status) {
        return Ok(());
    }
    let sort_order = next_order(&mut *conn, status).await?;
    sqlx::query("update project_tasks set status = $2, sort_order = $3, updated_at = now() where id = $1")
        .bind(task_id)
        .bind(status)
        .bind(sort_order)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The pinned spec a G3 handoff attaches to the implementation ticket.
pub struct PinnedSpec<'a> {
    pub id: &'a str,
    pub version: i64,
    pub title: &'a str,
    pub mode: &'a str,
}

/// `attachPinnedSpecToImplementation`: the review's implementation ticket
/// (created once when the review predates the link) gets the pinned spec.
pub async fn attach_pinned_spec_to_implementation(conn: &mut sqlx::PgConnection, review: &Map<String, Value>, spec: &PinnedSpec<'_>) -> sqlx::Result<String> {
    let review_id = js_text(review.get("id"));
    let mut target: Option<Map<String, Value>> = None;
    if let Some(id) = js::to_string(review.get("design_for_task_id")) {
        target = sqlx::query("select * from project_tasks where id = $1").bind(&id).fetch_optional(&mut *conn).await?.as_ref().map(node_row);
    }
    if target.is_none() {
        if let Some(id) = js::to_string(review.get("project_task_id")) {
            let candidate = sqlx::query("select * from project_tasks where id = $1").bind(&id).fetch_optional(&mut *conn).await?.as_ref().map(node_row);
            target = candidate.filter(|candidate| ticket_kind(candidate) != "design");
        }
    }
    let target = match target {
        Some(target) => target,
        None => {
            let id = new_id("ptask");
            let sort_order = next_order(&mut *conn, "backlog").await?;
            sqlx::query(
                "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, needs_design)
                 values ($1,$2,$3,$4,'backlog',$5,'feature',true)",
            )
            .bind(&id)
            .bind(js_text(review.get("project_id")))
            .bind(js::truncate(&format!("Implement design: {}", js_text(review.get("title"))), 300))
            .bind(format!("Implementation of the pinned design spec from design review `{review_id}`."))
            .bind(sort_order)
            .execute(&mut *conn)
            .await?;
            sqlx::query("select * from project_tasks where id = $1").bind(&id).fetch_one(&mut *conn).await.map(|row| node_row(&row))?
        }
    };
    let target_id = js_text(target.get("id"));
    let marker = format!("<!-- design-spec:{review_id}:{} -->", spec.id);
    let note = [
        "## Pinned design spec".to_string(),
        String::new(),
        marker.clone(),
        format!("The approved **{}** (version {}, {}) is attached to this ticket from design review `{review_id}`.", spec.title, spec.version, spec.mode),
        String::new(),
        "Open the design ticket to read the pinned artifact. A later draft cannot replace this version.".into(),
    ]
    .join("\n");
    let current = js::to_string(target.get("objective")).unwrap_or_default();
    let objective = if current.contains(&marker) {
        current
    } else if js::trim(&current).is_empty() {
        note
    } else {
        format!("{}\n\n{note}", js::trim(&current))
    };
    sqlx::query(
        "update project_tasks set needs_design = true, design_spec_version_id = $2, design_spec_review_id = $3, objective = $4, updated_at = now() where id = $1",
    )
    .bind(&target_id)
    .bind(spec.id)
    .bind(&review_id)
    .bind(&objective)
    .execute(&mut *conn)
    .await?;
    Ok(target_id)
}

