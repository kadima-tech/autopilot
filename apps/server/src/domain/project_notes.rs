//! A project's rough notes: the collection, and one note with its moves
//! between projects. The excerpt rule is the contracts' (`note_text`), shared
//! with the TypeScript code that still writes notes from the PM chat, the
//! MCP endpoint and global capture.

use autopilot_contracts::domain::{NoteRoutingBasis, NoteRoutingInfo, ProjectNoteStatus, ProjectNoteTransfer, ProjectTaskStatus};
use autopilot_contracts::note_text::project_note_excerpt;
use autopilot_contracts::parse_opt;
use autopilot_contracts::views::{
    NoteRestoreState, ProjectNoteCapturedVia, ProjectNoteSummary, ProjectNoteTicketLink, ProjectNoteView,
};
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;

use crate::db::{iso, iso_opt};

/// The origin join is project-matched: a corrupted pointer that crossed
/// projects must not render as a live origin.
const NOTE_SELECT: &str = "select n.id, n.project_id, n.title, n.body, n.status, n.promoted_task_id,
       n.promoted_at, n.archived_at, n.archived_from, n.dismissed_at, n.dismissed_reason, n.dismissed_from,
       n.revision, n.created_by, n.updated_by, n.captured_via, n.route_basis,
       n.route_confidence::text as route_confidence, n.route_shorthand, n.created_at, n.updated_at,
       t.title as promoted_task_title, t.status as promoted_task_status
  from project_notes n
  left join project_tasks t on t.id = n.promoted_task_id and t.project_id = n.project_id";

struct NoteRow {
    id: String,
    project_id: String,
    title: String,
    body: String,
    status: String,
    promoted_task_id: Option<String>,
    promoted_at: Option<DateTime<Utc>>,
    archived_at: Option<DateTime<Utc>>,
    archived_from: Option<String>,
    dismissed_at: Option<DateTime<Utc>>,
    dismissed_reason: Option<String>,
    dismissed_from: Option<String>,
    revision: i32,
    created_by: String,
    updated_by: String,
    captured_via: Option<String>,
    route_basis: Option<String>,
    route_confidence: Option<String>,
    route_shorthand: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    promoted_task_title: Option<String>,
    promoted_task_status: Option<String>,
}

impl NoteRow {
    fn read(row: &PgRow) -> sqlx::Result<NoteRow> {
        Ok(NoteRow {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            title: row.try_get("title")?,
            body: row.try_get("body")?,
            status: row.try_get("status")?,
            promoted_task_id: row.try_get("promoted_task_id")?,
            promoted_at: row.try_get("promoted_at")?,
            archived_at: row.try_get("archived_at")?,
            archived_from: row.try_get("archived_from")?,
            dismissed_at: row.try_get("dismissed_at")?,
            dismissed_reason: row.try_get("dismissed_reason")?,
            dismissed_from: row.try_get("dismissed_from")?,
            revision: row.try_get("revision")?,
            created_by: row.try_get("created_by")?,
            updated_by: row.try_get("updated_by")?,
            captured_via: row.try_get("captured_via")?,
            route_basis: row.try_get("route_basis")?,
            route_confidence: row.try_get("route_confidence")?,
            route_shorthand: row.try_get("route_shorthand")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            promoted_task_title: row.try_get("promoted_task_title")?,
            promoted_task_status: row.try_get("promoted_task_status")?,
        })
    }
}

/// A stored enum value, or `None` when the column holds something else.
fn known<T: autopilot_contracts::Contract>(value: Option<&str>) -> Option<T> {
    value.and_then(|text| parse_opt(&json!(text)))
}

fn task_status(value: Option<&str>) -> ProjectTaskStatus {
    known(value).unwrap_or(ProjectTaskStatus::Backlog)
}

/// An unknown stored status reads as `raw`.
fn note_status(value: &str) -> ProjectNoteStatus {
    known(Some(value)).unwrap_or(ProjectNoteStatus::Raw)
}

fn restore_state(value: Option<&str>) -> Option<NoteRestoreState> {
    known(value)
}

/// Tickets produced by these notes, grouped by note, in the order produced.
async fn ticket_links(db: &PgPool, project_id: &str, note_ids: &[String]) -> sqlx::Result<HashMap<String, Vec<ProjectNoteTicketLink>>> {
    let mut grouped: HashMap<String, Vec<ProjectNoteTicketLink>> = HashMap::new();
    if note_ids.is_empty() {
        return Ok(grouped);
    }
    let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "select l.note_id, t.id, t.title, t.status
           from project_note_tickets l
           join project_tasks t on t.id = l.task_id and t.project_id = l.project_id
          where l.project_id = $1 and l.note_id = any($2)
          order by l.created_at asc, t.id asc",
    )
    .bind(project_id)
    .bind(note_ids)
    .fetch_all(db)
    .await?;
    for (note_id, id, title, status) in rows {
        grouped.entry(note_id).or_default().push(ProjectNoteTicketLink {
            id,
            title: title.unwrap_or_default(),
            status: task_status(status.as_deref()),
        });
    }
    Ok(grouped)
}

fn summary(row: &NoteRow, links: Vec<ProjectNoteTicketLink>) -> ProjectNoteSummary {
    // The link table is authoritative; the pointer is kept for rows written
    // before it was backfilled.
    let promoted_task = links.first().cloned().or_else(|| {
        row.promoted_task_id.as_ref().map(|id| ProjectNoteTicketLink {
            id: id.clone(),
            title: row.promoted_task_title.clone().unwrap_or_default(),
            status: task_status(row.promoted_task_status.as_deref()),
        })
    });
    ProjectNoteSummary {
        id: row.id.clone(),
        project_id: row.project_id.clone(),
        title: row.title.clone(),
        excerpt: project_note_excerpt(&row.body, None),
        status: note_status(&row.status),
        promoted_task,
        produced_tickets: links,
        revision: i64::from(row.revision),
        created_at: iso(row.created_at),
        updated_at: iso(row.updated_at),
        promoted_at: iso_opt(row.promoted_at),
        archived_at: iso_opt(row.archived_at),
        dismissed_at: iso_opt(row.dismissed_at),
        dismissed_reason: row.dismissed_reason.clone(),
    }
}

fn view(row: &NoteRow, links: Vec<ProjectNoteTicketLink>, transfers: Vec<ProjectNoteTransfer>) -> ProjectNoteView {
    let routing = known::<NoteRoutingBasis>(row.route_basis.as_deref()).map(|basis| NoteRoutingInfo {
        basis,
        confidence: row.route_confidence.as_deref().and_then(|text| text.parse().ok()).unwrap_or(0.0),
        shorthand: row.route_shorthand.clone(),
    });
    ProjectNoteView {
        summary: summary(row, links),
        body: row.body.clone(),
        archived_from: restore_state(row.archived_from.as_deref()),
        dismissed_from: restore_state(row.dismissed_from.as_deref()),
        created_by: row.created_by.clone(),
        updated_by: row.updated_by.clone(),
        captured_via: Some(known::<ProjectNoteCapturedVia>(row.captured_via.as_deref())),
        routing: Some(routing),
        transfers: Some(transfers),
    }
}

/// Which notes the collection shows.
#[derive(Default)]
pub struct NoteFilter {
    /// One lifecycle status; without it, every status the flags allow.
    pub status: Option<ProjectNoteStatus>,
    /// Case-insensitive title or body search.
    pub query: String,
    pub include_archived: bool,
    pub include_dismissed: bool,
}

/// The collection. It never crosses a project boundary; archived and
/// dismissed notes are hidden unless asked for or filtered by status.
pub async fn list(db: &PgPool, project_id: &str, filter: &NoteFilter) -> sqlx::Result<Vec<ProjectNoteSummary>> {
    let query = filter.query.trim();
    let rows = sqlx::query(&format!(
        "{NOTE_SELECT}
          where n.project_id = $1
            and ($2::text is null or n.status = $2)
            and ($2::text is not null or $3 or n.status <> 'archived')
            and ($2::text is not null or $4 or n.status <> 'dismissed')
            and ($5 = '' or n.title ilike '%' || $5 || '%' or n.body ilike '%' || $5 || '%')
          order by n.updated_at desc, n.id asc"
    ))
    .bind(project_id)
    .bind(filter.status.map(|status| status.as_str()))
    .bind(filter.include_archived)
    .bind(filter.include_dismissed)
    .bind(query)
    .fetch_all(db)
    .await?
    .iter()
    .map(NoteRow::read)
    .collect::<sqlx::Result<Vec<_>>>()?;
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let mut links = ticket_links(db, project_id, &ids).await?;
    Ok(rows.iter().map(|row| summary(row, links.remove(&row.id).unwrap_or_default())).collect())
}

/// Newest-last record of a note's moves between projects.
async fn transfers(db: &PgPool, note_id: &str) -> sqlx::Result<Vec<ProjectNoteTransfer>> {
    let rows = sqlx::query(
        "select t.id, t.from_project_id, fp.name as from_project_name, t.to_project_id, tp.name as to_project_name,
                t.moved_at, t.moved_by, t.note_revision
           from project_note_transfers t
           left join projects fp on fp.id = t.from_project_id
           left join projects tp on tp.id = t.to_project_id
          where t.note_id = $1
          order by t.moved_at asc, t.id asc",
    )
    .bind(note_id)
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(ProjectNoteTransfer {
                id: row.try_get("id")?,
                from_project_id: row.try_get("from_project_id")?,
                from_project_name: row.try_get("from_project_name")?,
                to_project_id: row.try_get("to_project_id")?,
                to_project_name: row.try_get("to_project_name")?,
                moved_at: iso(row.try_get("moved_at")?),
                moved_by: row.try_get("moved_by")?,
                note_revision: i64::from(row.try_get::<i32, _>("note_revision")?),
            })
        })
        .collect()
}

/// One note with its body and moves; an id from another project is a miss.
pub async fn detail(db: &PgPool, project_id: &str, note_id: &str) -> sqlx::Result<Option<ProjectNoteView>> {
    let row = sqlx::query(&format!("{NOTE_SELECT} where n.project_id = $1 and n.id = $2"))
        .bind(project_id)
        .bind(note_id)
        .fetch_optional(db)
        .await?
        .as_ref()
        .map(NoteRow::read)
        .transpose()?;
    let Some(row) = row else { return Ok(None) };
    let links = ticket_links(db, project_id, std::slice::from_ref(&row.id)).await?.remove(&row.id).unwrap_or_default();
    let moves = transfers(db, note_id).await?;
    Ok(Some(view(&row, links, moves)))
}
