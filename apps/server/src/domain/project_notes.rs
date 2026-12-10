use autopilot_contracts::domain::{
    ProjectNoteStatus, ProjectNoteTransfer, ProjectTaskStatus, MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE,
};
use autopilot_contracts::commands::{ProjectNoteCreate, ProjectNotePromote, ProjectNoteTransfer as ProjectNoteTransferInput};
use autopilot_contracts::js;
use autopilot_contracts::note_text::{project_note_excerpt, project_note_title};
use autopilot_contracts::stream::{hint, StreamHintKind};
use autopilot_contracts::parse_opt;
use autopilot_contracts::views::{
    NoteRestoreState, ProjectNoteCapturedVia, ProjectNoteSummary, ProjectNoteTicketLink, ProjectNoteView, ProjectTaskOriginNote,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;

use crate::db::{iso, iso_opt};
use crate::domain::ids::new_id;
use crate::domain::note_capture::routing_info;
use crate::domain::design_tickets::next_order;
use crate::domain::{project_tasks, projects};
use crate::stream;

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

pub fn known<T: autopilot_contracts::Contract>(value: Option<&str>) -> Option<T> {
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

/// Its link, else the legacy pointer on the note.
pub async fn project_task_origin_note(db: &PgPool, task_id: &str, project_id: &str) -> sqlx::Result<Option<ProjectTaskOriginNote>> {
    let linked = sqlx::query(
        "select n.id, n.title, n.status
           from project_note_tickets l
           join project_notes n on n.id = l.note_id and n.project_id = l.project_id
          where l.task_id = $1 and l.project_id = $2",
    )
    .bind(task_id)
    .bind(project_id)
    .fetch_optional(db)
    .await?;
    let row = match linked {
        Some(row) => Some(row),
        None => {
            sqlx::query("select id, title, status from project_notes where promoted_task_id = $1 and project_id = $2")
                .bind(task_id)
                .bind(project_id)
                .fetch_optional(db)
                .await?
        }
    };
    row.map(|row| {
        Ok(ProjectTaskOriginNote {
            id: row.try_get("id")?,
            title: row.try_get::<Option<String>, _>("title")?.unwrap_or_default(),
            status: note_status(&row.try_get::<String, _>("status")?),
        })
    })
    .transpose()
}

/// Grouped by note, in the order produced.
pub async fn ticket_links(db: &PgPool, project_id: &str, note_ids: &[String]) -> sqlx::Result<HashMap<String, Vec<ProjectNoteTicketLink>>> {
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
    // The link table is authoritative; the pointer covers rows written before the backfill.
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
    let routing = routing_info(row.route_basis.as_deref(), row.route_confidence.as_deref(), row.route_shorthand.clone());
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

#[derive(Default)]
pub struct NoteFilter {
    /// Without it, every status the flags allow.
    pub status: Option<ProjectNoteStatus>,
    /// Case-insensitive title or body search.
    pub query: String,
    pub include_archived: bool,
    pub include_dismissed: bool,
}

/// Archived and dismissed notes are hidden unless asked for or filtered by status.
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

/// Newest last.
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

/// An id from another project is a miss.
pub async fn detail(db: &PgPool, project_id: &str, note_id: &str) -> sqlx::Result<Option<ProjectNoteView>> {
    view_of(db, project_id, note_id, true).await
}

/// With `with_moves` false its `transfers` are left empty, as a lifecycle command answers.
pub(crate) async fn view_of(db: &PgPool, project_id: &str, note_id: &str, with_moves: bool) -> sqlx::Result<Option<ProjectNoteView>> {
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
    let moves = if with_moves { transfers(db, note_id).await? } else { Vec::new() };
    Ok(Some(view(&row, links, moves)))
}


const REVISION_CONFLICT: &str = "This note changed in another window. Reload it to see the latest version.";

fn lifecycle_refusal(status: &str) -> String {
    match status {
        "promoted" => "This note was promoted and is read-only. Open its ticket instead.",
        "archived" => "This note is archived. Restore it before editing.",
        "dismissed" => "This note was dismissed from a refinement session. Restore it before editing.",
        _ => "This note cannot be changed in its current state.",
    }
    .to_string()
}

/// Measured in UTF-16 units.
fn too_long(title: &str, body: &str) -> Option<String> {
    if title.encode_utf16().count() > MAX_PROJECT_NOTE_TITLE {
        return Some(format!("A note title can be at most {MAX_PROJECT_NOTE_TITLE} characters."));
    }
    if body.encode_utf16().count() > MAX_PROJECT_NOTE_BODY {
        return Some(format!("A note body can be at most {MAX_PROJECT_NOTE_BODY} characters."));
    }
    None
}

pub async fn announce(tx: &mut sqlx::PgConnection, project_id: &str) -> sqlx::Result<()> {
    let mut fields = serde_json::Map::new();
    fields.insert("projectId".into(), json!(project_id));
    stream::publish(tx, &hint(StreamHintKind::Notes, fields)).await
}

async fn changed(db: &PgPool, project_id: &str, note_id: &str) -> sqlx::Result<Value> {
    let note = view_of(db, project_id, note_id, false).await?;
    Ok(json!({ "noteId": note_id, "projectId": project_id, "note": note }))
}

/// Titled from its body when it has no title.
pub async fn create(db: &PgPool, input: &ProjectNoteCreate) -> sqlx::Result<Result<Value, String>> {
    if !projects::exists(db, &input.project_id).await? {
        return Ok(Err("Unknown project".into()));
    }
    if js::trim(&input.title).is_empty() && js::trim(&input.body).is_empty() {
        return Ok(Err("Add a title or some text before saving a note.".into()));
    }
    if let Some(refusal) = too_long(&input.title, &input.body) {
        return Ok(Err(refusal));
    }
    let note_id = new_id("pnote");
    let mut tx = db.begin().await?;
    sqlx::query("insert into project_notes (id, project_id, title, body, status) values ($1, $2, $3, $4, 'raw')")
        .bind(&note_id)
        .bind(&input.project_id)
        .bind(project_note_title(Some(&json!(input.title)), Some(&json!(input.body))))
        .bind(&input.body)
        .execute(&mut *tx)
        .await?;
    announce(&mut tx, &input.project_id).await?;
    tx.commit().await?;
    Ok(Ok(changed(db, &input.project_id, &note_id).await?))
}

/// A note a plugin files on its own. The same `origin_key` files it once; true when it was new.
pub async fn file_system_note(db: &PgPool, project_id: &str, origin_key: &str, via: &str, title: &str, body: &str) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let inserted: Option<String> = sqlx::query_scalar(
        "insert into project_notes (id, project_id, title, body, status, captured_via, created_by, updated_by, origin_key)
         values ($1,$2,$3,$4,'raw',$5,$5,$5,$6)
         on conflict (origin_key) where origin_key is not null do nothing
         returning id",
    )
    .bind(new_id("pnote"))
    .bind(project_id)
    .bind(js::slice(title, 0, MAX_PROJECT_NOTE_TITLE))
    .bind(js::slice(body, 0, MAX_PROJECT_NOTE_BODY))
    .bind(via)
    .bind(origin_key)
    .fetch_optional(&mut *tx)
    .await?;
    if inserted.is_some() {
        announce(&mut tx, project_id).await?;
    }
    tx.commit().await?;
    Ok(inserted.is_some())
}

/// Rewrites a note a plugin filed; `close` archives it out of the inbox when it is still raw or shaping.
pub async fn update_system_note(db: &PgPool, project_id: &str, origin_key: &str, title: &str, body: &str, close: bool) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let updated = sqlx::query(
        "update project_notes set title = $3, body = $4, revision = revision + 1, updated_at = now(),
                archived_from = case when $5 and status in ('raw','shaping') then status else archived_from end,
                archived_at = case when $5 and status in ('raw','shaping') then now() else archived_at end,
                status = case when $5 and status in ('raw','shaping') then 'archived' else status end
          where project_id = $1 and origin_key = $2",
    )
    .bind(project_id)
    .bind(origin_key)
    .bind(js::slice(title, 0, MAX_PROJECT_NOTE_TITLE))
    .bind(js::slice(body, 0, MAX_PROJECT_NOTE_BODY))
    .bind(close)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() > 0 {
        announce(&mut tx, project_id).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub enum Step<'a> {
    Update { title: Option<&'a str>, body: Option<&'a str> },
    Shape,
    Archive,
    Restore,
}

/// The row lock and the revision guard stop two windows from silently overwriting each other.
pub async fn step(db: &PgPool, project_id: &str, note_id: &str, expected_revision: Option<i64>, step: Step<'_>) -> sqlx::Result<Result<Value, String>> {
    let mut tx = db.begin().await?;
    let Some(note) = sqlx::query(
        "select status, revision, title, body, archived_from, dismissed_from from project_notes
          where id = $1 and project_id = $2 for update",
    )
    .bind(note_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Err("Unknown note".into()));
    };
    let status: String = note.try_get("status")?;
    let revision: i32 = note.try_get("revision")?;
    if expected_revision.is_some_and(|expected| expected != i64::from(revision)) {
        return Ok(Err(REVISION_CONFLICT.into()));
    }
    let editable = status == "raw" || status == "shaping";
    let updated = match step {
        Step::Update { title, body } => {
            if !editable {
                return Ok(Err(lifecycle_refusal(&status)));
            }
            let title = title.map_or_else(|| note.try_get::<String, _>("title"), |title| Ok(title.to_string()))?;
            let body = body.map_or_else(|| note.try_get::<String, _>("body"), |body| Ok(body.to_string()))?;
            if js::trim(&title).is_empty() && js::trim(&body).is_empty() {
                return Ok(Err("Keep a title or some text in the note.".into()));
            }
            if let Some(refusal) = too_long(&title, &body) {
                return Ok(Err(refusal));
            }
            sqlx::query(
                "update project_notes set title = $3, body = $4, revision = revision + 1, updated_at = now()
                  where id = $1 and project_id = $2 and status in ('raw', 'shaping') and revision = $5",
            )
            .bind(note_id)
            .bind(project_id)
            .bind(project_note_title(Some(&json!(title)), Some(&json!(body))))
            .bind(&body)
            .bind(revision)
            .execute(&mut *tx)
            .await?
        }
        Step::Shape => {
            if status == "shaping" {
                return Ok(Err("This note is already being shaped.".into()));
            }
            if status != "raw" {
                return Ok(Err(lifecycle_refusal(&status)));
            }
            if js::trim(&note.try_get::<String, _>("title")?).is_empty() {
                return Ok(Err("Give the note a title before shaping it.".into()));
            }
            sqlx::query(
                "update project_notes set status = 'shaping', revision = revision + 1, updated_at = now()
                  where id = $1 and project_id = $2 and status = 'raw' and revision = $3",
            )
            .bind(note_id)
            .bind(project_id)
            .bind(revision)
            .execute(&mut *tx)
            .await?
        }
        Step::Archive => {
            if !editable {
                return Ok(Err(lifecycle_refusal(&status)));
            }
            sqlx::query(
                "update project_notes
                    set status = 'archived', archived_from = $3, archived_at = now(),
                        dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                        revision = revision + 1, updated_at = now()
                  where id = $1 and project_id = $2 and status in ('raw', 'shaping') and revision = $4",
            )
            .bind(note_id)
            .bind(project_id)
            .bind(&status)
            .bind(revision)
            .execute(&mut *tx)
            .await?
        }
        Step::Restore => {
            if status != "archived" && status != "dismissed" {
                return Ok(Err("Only an archived or dismissed note can be restored.".into()));
            }
            let archived_from: Option<String> = note.try_get("archived_from")?;
            let dismissed_from: Option<String> = note.try_get("dismissed_from")?;
            if status == "archived" && archived_from.is_none() {
                return Ok(Err("This note was promoted and keeps its ticket links. Refine it to update the linked ticket.".into()));
            }
            let from = if status == "dismissed" { dismissed_from } else { archived_from };
            let restored = if from.as_deref() == Some("shaping") { "shaping" } else { "raw" };
            let done = sqlx::query(
                "update project_notes
                    set status = $3, archived_from = null, archived_at = null,
                        dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                        revision = revision + 1, updated_at = now()
                  where id = $1 and project_id = $2 and status = $4 and revision = $5",
            )
            .bind(note_id)
            .bind(project_id)
            .bind(restored)
            .bind(&status)
            .bind(revision)
            .execute(&mut *tx)
            .await?;
            if done.rows_affected() > 0 && status == "dismissed" {
                // The refinement session offers the note again.
                sqlx::query(
                    "update note_refinement_items set state = 'proposed', reason = '', updated_at = now()
                      where note_id = $1 and state = 'dismissed'",
                )
                .bind(note_id)
                .execute(&mut *tx)
                .await?;
            }
            done
        }
    };
    if updated.rows_affected() == 0 {
        return Ok(Err(REVISION_CONFLICT.into()));
    }
    announce(&mut tx, project_id).await?;
    tx.commit().await?;
    Ok(Ok(changed(db, project_id, note_id).await?))
}

const MOVE_CONFLICT: &str = "This note changed in another window. Reload it before moving it.";

/// The revision advances and a capture pointing at the note follows it; a promoted note stays, since its ticket belongs to this project.
pub async fn transfer(db: &PgPool, input: &ProjectNoteTransferInput, actor: &str) -> sqlx::Result<Result<Value, String>> {
    if input.project_id == input.target_project_id {
        return Ok(Err("The note is already in that project.".into()));
    }
    let mut tx = db.begin().await?;
    let Some(note) = sqlx::query("select status, revision from project_notes where id = $1 and project_id = $2 for update")
        .bind(&input.note_id)
        .bind(&input.project_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err("Unknown note".into()));
    };
    if note.try_get::<String, _>("status")? == "promoted" {
        return Ok(Err("A promoted note cannot move: its ticket belongs to this project.".into()));
    }
    let linked: Option<String> = sqlx::query_scalar("select id from project_note_tickets where note_id = $1 limit 1")
        .bind(&input.note_id)
        .fetch_optional(&mut *tx)
        .await?;
    if linked.is_some() {
        return Ok(Err("A promoted note linked to a ticket cannot move: its ticket belongs to this project.".into()));
    }
    let revision: i32 = note.try_get("revision")?;
    if input.expected_revision.is_some_and(|expected| expected != i64::from(revision)) {
        return Ok(Err(MOVE_CONFLICT.into()));
    }
    let target: Option<i32> = sqlx::query_scalar("select 1 from projects where id = $1").bind(&input.target_project_id).fetch_optional(&mut *tx).await?;
    if target.is_none() {
        return Ok(Err("Unknown destination project".into()));
    }
    let next = revision + 1;
    let moved = sqlx::query(
        "update project_notes set project_id = $3, revision = $4, updated_by = $5, updated_at = now()
          where id = $1 and project_id = $2 and revision = $6",
    )
    .bind(&input.note_id)
    .bind(&input.project_id)
    .bind(&input.target_project_id)
    .bind(next)
    .bind(actor)
    .bind(revision)
    .execute(&mut *tx)
    .await?;
    if moved.rows_affected() == 0 {
        return Ok(Err(MOVE_CONFLICT.into()));
    }
    sqlx::query(
        "insert into project_note_transfers (id, note_id, from_project_id, to_project_id, moved_by, note_revision)
         values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(new_id("pntr"))
    .bind(&input.note_id)
    .bind(&input.project_id)
    .bind(&input.target_project_id)
    .bind(actor)
    .bind(next)
    .execute(&mut *tx)
    .await?;
    sqlx::query("update note_captures set project_id = $2, updated_at = now() where project_note_id = $1")
        .bind(&input.note_id)
        .bind(&input.target_project_id)
        .execute(&mut *tx)
        .await?;
    announce(&mut tx, &input.project_id).await?;
    announce(&mut tx, &input.target_project_id).await?;
    // The capture tray points at this note too; its destination moved.
    stream::publish_hint(&mut tx, StreamHintKind::NoteCaptures).await?;
    tx.commit().await?;
    let Some(view) = view_of(db, &input.target_project_id, &input.note_id, true).await? else {
        return Ok(Err("The note moved but could not be read back.".into()));
    };
    Ok(Ok(json!({ "ok": true, "note": view, "fromProjectId": input.project_id, "targetProjectId": input.target_project_id })))
}

/// The note is archived pointing at the new ticket.
pub async fn promote(db: &PgPool, input: &ProjectNotePromote) -> anyhow::Result<Result<Value, String>> {
    let (project_id, note_id) = (&input.project_id, &input.note_id);
    let mut tx = db.begin().await?;
    let Some(note) = sqlx::query("select status, revision, promoted_at, title, body from project_notes where id = $1 and project_id = $2 for update")
        .bind(note_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err("Unknown note".into()));
    };
    let status: String = note.try_get("status")?;
    let revision: i32 = note.try_get("revision")?;
    if input.expected_revision.is_some_and(|expected| expected != i64::from(revision)) {
        return Ok(Err(REVISION_CONFLICT.into()));
    }
    let linked: Option<String> =
        sqlx::query_scalar("select id from project_note_tickets where note_id = $1 limit 1").bind(note_id).fetch_optional(&mut *tx).await?;
    let promoted_at: Option<DateTime<Utc>> = note.try_get("promoted_at")?;
    if status == "promoted" || (status == "archived" && promoted_at.is_some()) || linked.is_some() {
        return Ok(Err("This note has already been promoted.".into()));
    }
    if status != "shaping" {
        return Ok(Err(if status == "dismissed" {
            "This note was dismissed from a refinement session. Restore it before promoting it.".into()
        } else {
            "Only a shaping note can be promoted to a ticket.".into()
        }));
    }
    if js::trim(&note.try_get::<Option<String>, _>("title")?.unwrap_or_default()).is_empty() {
        return Ok(Err("Give the note a title before promoting it.".into()));
    }
    let objective = match &input.objective {
        Some(objective) => objective.clone(),
        None => note.try_get::<Option<String>, _>("body")?.unwrap_or_default(),
    };
    if js::length(&objective) > MAX_PROJECT_NOTE_BODY {
        return Ok(Err(format!("A ticket objective can be at most {MAX_PROJECT_NOTE_BODY} characters.")));
    }
    let task_status = input.status.as_str();
    let task_id = new_id("ptask");
    sqlx::query(
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, needs_design)
         values ($1,$2,$3,$4,$5,$6,'feature',false)",
    )
    .bind(&task_id)
    .bind(project_id)
    .bind(&input.title)
    .bind(&objective)
    .bind(task_status)
    .bind(next_order(&mut *tx, task_status).await?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("insert into project_note_tickets(id, project_id, note_id, task_id) values ($1,$2,$3,$4)")
        .bind(new_id("pnt"))
        .bind(project_id)
        .bind(note_id)
        .bind(&task_id)
        .execute(&mut *tx)
        .await?;
    let archived = sqlx::query(
        "update project_notes
            set status = 'archived', promoted_task_id = $3, promoted_at = now(),
                archived_at = now(), archived_from = null,
                dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                revision = revision + 1, updated_at = now()
          where id = $1 and project_id = $2 and status = 'shaping'",
    )
    .bind(note_id)
    .bind(project_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    if archived.rows_affected() == 0 {
        return Ok(Err("The note changed while it was being promoted.".into()));
    }
    announce(&mut tx, project_id).await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    let note = view_of(db, project_id, note_id, false).await?;
    let task = project_tasks::get_project_task_view(db, &task_id).await?;
    Ok(Ok(json!({ "projectId": project_id, "noteId": note_id, "taskId": task_id, "note": note, "task": task })))
}
