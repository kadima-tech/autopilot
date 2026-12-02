//! The global capture tray: the recent captures, one capture, and
//! acknowledging one (`note.capture.ack`). Port of the reads of
//! `NoteCaptureService` in `apps/api/src/domain/note-capture.ts`. Capturing,
//! routing, resolving and retrying stay there: they route in the background
//! and broadcast each capture on the event bus.

use autopilot_contracts::domain::{NoteCaptureStatus, NoteCaptureView, NoteRouteCandidate, NoteRoutingBasis, NoteRoutingInfo};
use autopilot_contracts::js;
use autopilot_contracts::note_text::project_note_excerpt;
use autopilot_contracts::schema::js_to_number;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::project_notes::known;

/// The tray never reads an unbounded log.
pub const MAX_NOTE_CAPTURES: i64 = 30;

const CAPTURE_SELECT: &str = "select c.id, c.title, c.body, c.status, c.project_id, p.name as project_name, c.project_note_id,
       c.route_basis, c.route_confidence::text as route_confidence, c.route_shorthand, c.candidates, c.reason, c.error,
       c.created_at, c.updated_at, c.filed_at, c.acknowledged_at
  from note_captures c
  left join projects p on p.id = c.project_id";

/// How a destination was chosen, from the stored columns a capture and a note share.
pub fn routing_info(basis: Option<&str>, confidence: Option<&str>, shorthand: Option<String>) -> Option<NoteRoutingInfo> {
    known::<NoteRoutingBasis>(basis).map(|basis| NoteRoutingInfo {
        basis,
        confidence: confidence.and_then(|text| text.parse().ok()).unwrap_or(0.0),
        shorthand,
    })
}

/// The stored candidates, leniently: rows without a project are dropped.
fn candidates(value: Option<Value>) -> Vec<NoteRouteCandidate> {
    let parsed = match value {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(other) => other,
        None => Value::Null,
    };
    let Value::Array(items) = parsed else { return Vec::new() };
    items
        .iter()
        .filter_map(Value::as_object)
        .map(|item| {
            let field = |camel: &str, snake: &str| item.get(camel).filter(|v| !v.is_null()).or_else(|| item.get(snake)).filter(|v| !v.is_null());
            NoteRouteCandidate {
                project_id: js::to_string(field("projectId", "project_id")).unwrap_or_default(),
                project_name: js::to_string(field("projectName", "project_name")).unwrap_or_default(),
                score: field("score", "score").map_or(0.0, |score| js_to_number(Some(score))),
                reason: js::to_string(field("reason", "reason")).unwrap_or_default(),
            }
        })
        .filter(|candidate| !candidate.project_id.is_empty())
        .collect()
}

fn view(row: &PgRow) -> sqlx::Result<NoteCaptureView> {
    let body: String = row.try_get("body")?;
    let status: String = row.try_get("status")?;
    let basis: Option<String> = row.try_get("route_basis")?;
    let confidence: Option<String> = row.try_get("route_confidence")?;
    Ok(NoteCaptureView {
        id: row.try_get("id")?,
        title: row.try_get("title")?,
        excerpt: project_note_excerpt(&body, None),
        body,
        status: known(Some(&status)).unwrap_or(NoteCaptureStatus::Pending),
        project_id: row.try_get("project_id")?,
        project_name: row.try_get("project_name")?,
        project_note_id: row.try_get("project_note_id")?,
        routing: routing_info(basis.as_deref(), confidence.as_deref(), row.try_get("route_shorthand")?),
        candidates: candidates(row.try_get("candidates")?),
        reason: row.try_get("reason")?,
        error: row.try_get("error")?,
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
        filed_at: iso_opt(row.try_get("filed_at")?),
        acknowledged_at: iso_opt(row.try_get("acknowledged_at")?),
    })
}

/// The most recent captures, newest first.
pub async fn list(db: &PgPool) -> sqlx::Result<Vec<NoteCaptureView>> {
    sqlx::query(&format!("{CAPTURE_SELECT} order by c.created_at desc, c.id asc limit $1"))
        .bind(MAX_NOTE_CAPTURES)
        .fetch_all(db)
        .await?
        .iter()
        .map(view)
        .collect()
}

pub async fn get(db: &PgPool, id: &str) -> sqlx::Result<Option<NoteCaptureView>> {
    sqlx::query(&format!("{CAPTURE_SELECT} where c.id = $1")).bind(id).fetch_optional(db).await?.as_ref().map(view).transpose()
}

/// `note.capture.ack`: the tray stops calling attention to a capture.
pub async fn acknowledge(db: &PgPool, id: &str) -> sqlx::Result<Option<NoteCaptureView>> {
    sqlx::query("update note_captures set acknowledged_at = now(), updated_at = now() where id = $1").bind(id).execute(db).await?;
    get(db, id).await
}
