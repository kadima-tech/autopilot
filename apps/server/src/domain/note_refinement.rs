//! Refinement sessions: port of `apps/api/src/domain/note-refinement.ts`.
//! The TypeScript copy stays for the planning service there, which runs
//! them unless both `AUTOPILOT_WORKER_HUB` and `AUTOPILOT_PLUGIN_HOST` are
//! `rust` (`domain/planning_refinement.rs`).

use std::collections::{HashMap, HashSet};

use autopilot_contracts::domain::ProjectNoteStatus;
use autopilot_contracts::views::ProjectNoteView;
use autopilot_contracts::planning::{
    NoteRefinementItem, NoteRefinementProposal, NoteRefinementSession, NoteRefinementSessionStatus, NoteRefinementState, PlanningActionStatus,
    RefineIntent, RefinementDraftRevision, RefinementRevisionKind,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::db::{iso, stored_json, stored_object};
use crate::domain::ids::new_id;
use crate::domain::project_notes::{self, known, ticket_links, NoteFilter};

/// A JSON list column as strings (`jsonList`); anything else is empty.
fn json_list(value: Option<Value>) -> Vec<String> {
    match value.as_ref().map(stored_json) {
        Some(Value::Array(items)) => items.iter().map(|item| autopilot_contracts::js::to_string(Some(item)).unwrap_or_else(|| "null".into())).collect(),
        _ => Vec::new(),
    }
}

fn iso_or_now(value: Option<DateTime<Utc>>) -> String {
    value.map(iso).unwrap_or_else(autopilot_contracts::js::now_iso)
}

fn string_field(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

/// A session is complete once no draft waits and every note is dismissed or promoted (`refreshRefinementSessionState`).
pub async fn refresh_refinement_session_state(db: &PgPool, session_id: &str) -> sqlx::Result<()> {
    let pending: i64 = sqlx::query_scalar(
        "select count(*) from planning_actions where status = 'pending' and action->>'kind' = 'refine_note' and action->>'sessionId' = $1",
    )
    .bind(session_id)
    .fetch_one(db)
    .await?;
    let states: Vec<String> = sqlx::query_scalar("select state from note_refinement_items where session_id = $1").bind(session_id).fetch_all(db).await?;
    let settled = states.iter().all(|state| state == "dismissed" || state == "promoted");
    sqlx::query("update note_refinement_sessions set status = $2, updated_at = now() where id = $1")
        .bind(session_id)
        .bind(if pending == 0 && settled { "completed" } else { "open" })
        .execute(db)
        .await?;
    Ok(())
}

/// Close every session in a conversation whose refinement is complete, when a turn there ends (`closeCompletedRefinementSessions`).
pub async fn close_completed_refinement_sessions(db: &PgPool, conversation_id: &str) -> sqlx::Result<()> {
    let open: Vec<String> = sqlx::query_scalar("select id from note_refinement_sessions where conversation_id = $1 and status = 'open'")
        .bind(conversation_id)
        .fetch_all(db)
        .await?;
    for id in open {
        refresh_refinement_session_state(db, &id).await?;
    }
    Ok(())
}

/// Reopen a conversation's closed sessions, as a follow-up reopens a finished
/// workstream, unless another open session now holds one of their notes (`reopenRefinementSessions`).
pub async fn reopen_refinement_sessions(tx: &mut sqlx::PgConnection, conversation_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "update note_refinement_sessions s
            set status = 'open', updated_at = now()
          where s.conversation_id = $1 and s.status = 'completed'
            and not exists (
              select 1
                from note_refinement_items mine
                join note_refinement_items other on other.note_id = mine.note_id and other.session_id <> mine.session_id
                join note_refinement_sessions live on live.id = other.session_id and live.status = 'open'
               where mine.session_id = s.id)",
    )
    .bind(conversation_id)
    .execute(tx)
    .await?;
    Ok(())
}

/// Every refinement session in one PM conversation, newest first. Proposals
/// are read from `planning_actions` by `sessionId`; the session tables carry
/// only scope and per-note state.
pub async fn list_refinement_sessions(db: &PgPool, project_id: &str, conversation_id: &str) -> anyhow::Result<Vec<NoteRefinementSession>> {
    let sessions = sqlx::query(
        "select * from note_refinement_sessions where project_id = $1 and conversation_id = $2 order by created_at desc, id desc",
    )
    .bind(project_id)
    .bind(conversation_id)
    .fetch_all(db)
    .await?;
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let session_ids: Vec<String> = sessions.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<_>>()?;
    let items = sqlx::query(
        "select i.*, n.title, n.status as note_status from note_refinement_items i join project_notes n on n.id = i.note_id
          where i.session_id = any($1) order by i.created_at asc, i.id asc",
    )
    .bind(&session_ids)
    .fetch_all(db)
    .await?;
    let actions = sqlx::query(
        "select a.id, a.action, a.status, a.result from planning_actions a
          where a.conversation_id = $1 and a.action->>'kind' = 'refine_note' and a.action->>'sessionId' = any($2)
          order by a.created_at asc, a.id asc",
    )
    .bind(conversation_id)
    .bind(&session_ids)
    .fetch_all(db)
    .await?;
    let revision_rows =
        sqlx::query("select * from note_refinement_revisions where session_id = any($1) order by created_at asc, id asc").bind(&session_ids).fetch_all(db).await?;

    let mut revisions: HashMap<String, Vec<RefinementDraftRevision>> = HashMap::new();
    for row in &revision_rows {
        let kind: String = row.try_get("kind")?;
        revisions.entry(row.try_get("action_id")?).or_default().push(RefinementDraftRevision {
            kind: known(Some(&kind)).unwrap_or(RefinementRevisionKind::Revised),
            reason: row.try_get::<Option<String>, _>("reason")?.unwrap_or_default(),
            fields: json_list(row.try_get("fields")?),
            related_action_ids: json_list(row.try_get("related_action_ids")?),
            created_at: iso_or_now(row.try_get("created_at")?),
        });
    }

    let mut note_ids: Vec<String> = Vec::new();
    for row in &items {
        let note_id: String = row.try_get("note_id")?;
        if !note_ids.contains(&note_id) {
            note_ids.push(note_id);
        }
    }
    let links = ticket_links(db, project_id, &note_ids).await?;

    let mut proposals: HashMap<String, Vec<NoteRefinementProposal>> = HashMap::new();
    for row in &actions {
        let id: String = row.try_get("id")?;
        let action = stored_object(row.try_get("action")?);
        let result = stored_object(row.try_get("result")?);
        let key = format!(
            "{}:{}",
            autopilot_contracts::js::to_string(action.get("sessionId")).unwrap_or_else(|| "undefined".into()),
            autopilot_contracts::js::to_string(action.get("noteId")).unwrap_or_else(|| "undefined".into())
        );
        let status: String = row.try_get("status")?;
        proposals.entry(key).or_default().push(NoteRefinementProposal {
            intent: if action.get("intent").and_then(Value::as_str) == Some("update") { RefineIntent::Update } else { RefineIntent::Create },
            title: autopilot_contracts::js::to_string(action.get("title")).unwrap_or_default(),
            status: known(Some(&status)).unwrap_or(PlanningActionStatus::Pending),
            task_id: string_field(result.get("taskId")).or_else(|| string_field(action.get("targetTaskId"))),
            revisions: revisions.get(&id).cloned().unwrap_or_default(),
            action_id: id,
        });
    }

    let mut by_session: HashMap<String, Vec<NoteRefinementItem>> = HashMap::new();
    for row in &items {
        let session_id: String = row.try_get("session_id")?;
        let note_id: String = row.try_get("note_id")?;
        let state: Option<String> = row.try_get("state")?;
        let note_status: Option<String> = row.try_get("note_status")?;
        let item = NoteRefinementItem {
            title: row.try_get::<Option<String>, _>("title")?.unwrap_or_default(),
            note_status: known(Some(note_status.as_deref().unwrap_or("raw"))).unwrap_or(ProjectNoteStatus::Raw),
            state: match state.as_deref() {
                Some("dismissed") => NoteRefinementState::Dismissed,
                Some("promoted") => NoteRefinementState::Promoted,
                _ => NoteRefinementState::Proposed,
            },
            reason: row.try_get::<Option<String>, _>("reason")?.unwrap_or_default(),
            produced_tickets: links.get(&note_id).cloned().unwrap_or_default(),
            proposals: proposals.get(&format!("{session_id}:{note_id}")).cloned().unwrap_or_default(),
            note_id,
        };
        by_session.entry(session_id).or_default().push(item);
    }

    sessions
        .iter()
        .map(|row| {
            let id: String = row.try_get("id")?;
            let status: Option<String> = row.try_get("status")?;
            Ok(NoteRefinementSession {
                project_id: row.try_get("project_id")?,
                conversation_id: row.try_get("conversation_id")?,
                status: if status.as_deref() == Some("completed") { NoteRefinementSessionStatus::Completed } else { NoteRefinementSessionStatus::Open },
                notes: by_session.remove(&id).unwrap_or_default(),
                created_at: iso_or_now(row.try_get("created_at")?),
                updated_at: iso_or_now(row.try_get("updated_at")?),
                id,
            })
        })
        .collect()
}

/// The notes a refinement may cover: the named ones (each must exist), or up
/// to twelve unrefined ones (`scopeNotesForRefinement`).
pub async fn scope_notes_for_refinement(db: &PgPool, project_id: &str, note_ids: Option<&[String]>) -> anyhow::Result<Result<Vec<ProjectNoteView>, String>> {
    if let Some(ids) = note_ids.filter(|ids| !ids.is_empty()) {
        let mut notes = Vec::new();
        let mut missing = Vec::new();
        for id in unique(ids) {
            match project_notes::detail(db, project_id, id).await? {
                Some(note) => notes.push(note),
                None => missing.push(id.as_str()),
            }
        }
        if !missing.is_empty() {
            return Ok(Err(format!("Unknown note for this project: {}", missing.join(", "))));
        }
        return Ok(Ok(notes));
    }
    let mut unrefined = Vec::new();
    for status in [ProjectNoteStatus::Raw, ProjectNoteStatus::Shaping] {
        unrefined.extend(project_notes::list(db, project_id, &NoteFilter { status: Some(status), ..NoteFilter::default() }).await?);
    }
    let mut notes = Vec::new();
    for note in unrefined.iter().take(12) {
        if let Some(view) = project_notes::detail(db, project_id, &note.id).await? {
            notes.push(view);
        }
    }
    Ok(Ok(notes))
}

/// Each id once, in first-seen order (`new Set`).
pub fn unique(ids: &[String]) -> Vec<&String> {
    let mut seen: Vec<&String> = Vec::new();
    for id in ids {
        if !seen.contains(&id) {
            seen.push(id);
        }
    }
    seen
}

/// One session of a conversation (`getRefinementSession`).
pub async fn get_refinement_session(db: &PgPool, project_id: &str, conversation_id: &str, session_id: &str) -> anyhow::Result<Option<NoteRefinementSession>> {
    Ok(list_refinement_sessions(db, project_id, conversation_id).await?.into_iter().find(|session| session.id == session_id))
}

/// One session by id, from whichever conversation holds it (`getRefinementSessionById`).
pub async fn get_refinement_session_by_id(db: &PgPool, project_id: &str, session_id: &str) -> anyhow::Result<Option<NoteRefinementSession>> {
    let conversation: Option<String> = sqlx::query_scalar("select conversation_id from note_refinement_sessions where id = $1 and project_id = $2")
        .bind(session_id)
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    match conversation {
        Some(conversation) => get_refinement_session(db, project_id, &conversation, session_id).await,
        None => Ok(None),
    }
}

/// Where a live session lives and which notes it holds (`OpenRefinement`).
pub struct OpenRefinement {
    pub id: String,
    pub conversation_id: String,
    pub conversation_kind: &'static str,
    pub note_ids: Vec<String>,
}

/// Live sessions that already cover any of `note_ids` (`openRefinementsForNotes`).
pub async fn open_refinements_for_notes(db: &PgPool, project_id: &str, note_ids: &[String]) -> anyhow::Result<Vec<OpenRefinement>> {
    if note_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "select s.id, s.conversation_id, c.kind, array_agg(distinct i.note_id order by i.note_id) as note_ids
           from note_refinement_sessions s
           join note_refinement_items i on i.session_id = s.id
           join planning_conversations c on c.id = s.conversation_id
          where s.project_id = $1 and s.status = 'open' and i.note_id = any($2::text[])
          group by s.id, s.conversation_id, c.kind, s.created_at
          order by s.created_at asc, s.id asc",
    )
    .bind(project_id)
    .bind(note_ids)
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            let kind: Option<String> = row.try_get("kind")?;
            Ok(OpenRefinement {
                id: row.try_get("id")?,
                conversation_id: row.try_get("conversation_id")?,
                conversation_kind: match kind.as_deref() {
                    Some("breakout") => "breakout",
                    Some("mcp") => "mcp",
                    _ => "pm",
                },
                note_ids: row.try_get::<Vec<String>, _>("note_ids")?,
            })
        })
        .collect()
}

/// Persist the notes in scope before anything is proposed (`createRefinementSession`).
pub async fn create_refinement_session(db: &PgPool, project_id: &str, conversation_id: &str, note_ids: &[String]) -> anyhow::Result<NoteRefinementSession> {
    if note_ids.is_empty() {
        anyhow::bail!("A refinement session needs at least one note.");
    }
    let session_id = new_id("nref");
    let mut tx = db.begin().await?;
    sqlx::query("insert into note_refinement_sessions(id, project_id, conversation_id) values ($1,$2,$3)")
        .bind(&session_id)
        .bind(project_id)
        .bind(conversation_id)
        .execute(&mut *tx)
        .await?;
    for note_id in unique(note_ids) {
        sqlx::query("insert into note_refinement_items(id, session_id, note_id, state) values ($1,$2,$3,'proposed') on conflict (session_id, note_id) do nothing")
            .bind(new_id("nitem"))
            .bind(&session_id)
            .bind(note_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    get_refinement_session(db, project_id, conversation_id, &session_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("The refinement session could not be read back."))
}

/// What the discussion did to one draft (`recordDraftRevision`).
pub async fn record_draft_revision(db: &PgPool, session_id: &str, action_id: &str, kind: &str, reason: &str, fields: &[&str], related: &[String]) -> sqlx::Result<()> {
    sqlx::query("insert into note_refinement_revisions(id, session_id, action_id, kind, reason, fields, related_action_ids) values ($1,$2,$3,$4,$5,$6::jsonb,$7::jsonb)")
        .bind(new_id("nrev"))
        .bind(session_id)
        .bind(action_id)
        .bind(kind)
        .bind(reason)
        .bind(json!(fields))
        .bind(json!(related))
        .execute(db)
        .await?;
    Ok(())
}

/// Every open session item of a note becomes promoted once a ticket exists (`markNotePromotedInRefinements`).
pub async fn mark_note_promoted_in_refinements(db: &PgPool, note_id: &str) -> sqlx::Result<()> {
    sqlx::query("update note_refinement_items set state = 'promoted', reason = '', updated_at = now() where note_id = $1 and state <> 'dismissed'")
        .bind(note_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Dismiss one note from a session; the note is soft-hidden with the reason
/// (`dismissNoteInRefinement`). The note as it is afterwards.
pub async fn dismiss_note_in_refinement(
    db: &PgPool,
    project_id: &str,
    conversation_id: &str,
    session_id: &str,
    note_id: &str,
    reason: &str,
) -> anyhow::Result<Result<ProjectNoteView, String>> {
    let reason = autopilot_contracts::js::trim(reason);
    if reason.is_empty() {
        return Ok(Err("A dismissal needs a reason.".into()));
    }
    let mut tx = db.begin().await?;
    let session: Option<String> = sqlx::query_scalar("select id from note_refinement_sessions where id = $1 and project_id = $2 and conversation_id = $3")
        .bind(session_id)
        .bind(project_id)
        .bind(conversation_id)
        .fetch_optional(&mut *tx)
        .await?;
    if session.is_none() {
        return Ok(Err("Unknown refinement session".into()));
    }
    let item: Option<String> =
        sqlx::query_scalar("select id from note_refinement_items where session_id = $1 and note_id = $2").bind(session_id).bind(note_id).fetch_optional(&mut *tx).await?;
    if item.is_none() {
        return Ok(Err("This note is not part of the refinement session.".into()));
    }
    let status: Option<String> = sqlx::query_scalar("select status from project_notes where id = $1 and project_id = $2 for update")
        .bind(note_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(status) = status else { return Ok(Err("Unknown note".into())) };
    if status == "dismissed" {
        sqlx::query("update note_refinement_items set reason = $3, updated_at = now() where session_id = $1 and note_id = $2")
            .bind(session_id)
            .bind(note_id)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
    } else {
        if status != "raw" && status != "shaping" {
            return Ok(Err("Only an unrefined note can be dismissed from a refinement session.".into()));
        }
        sqlx::query("update note_refinement_items set state = 'dismissed', reason = $2, updated_at = now() where note_id = $1 and state <> 'promoted'")
            .bind(note_id)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "update project_notes set status = 'dismissed', dismissed_from = $3, dismissed_at = now(), dismissed_reason = $4, revision = revision + 1, updated_at = now()
              where id = $1 and project_id = $2 and status in ('raw','shaping')",
        )
        .bind(note_id)
        .bind(project_id)
        .bind(&status)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let note = project_notes::detail(db, project_id, note_id).await?;
    let current = get_refinement_session(db, project_id, conversation_id, session_id).await?;
    Ok(match (note, current) {
        (Some(note), Some(_)) => Ok(note),
        _ => Err("The dismissed note could not be read back.".into()),
    })
}

/// Lower-cased words of four letters or more, without filler (`tokens`).
fn tokens(value: &str) -> HashSet<String> {
    const SKIP: [&str; 9] = ["this", "that", "with", "from", "into", "should", "would", "when", "then"];
    value
        .to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|token| token.len() >= 4 && !SKIP.contains(token))
        .map(str::to_string)
        .collect()
}

fn ticket_kind(kind: Option<&str>) -> &'static str {
    if kind.unwrap_or("feature") == "design" {
        "design"
    } else {
        "feature"
    }
}

/// The scoped read a PM gets before proposing: the notes with their bodies,
/// the tickets they produced, related open tickets, and the conventions
/// (`loadRefinementContext`).
pub async fn load_refinement_context(db: &PgPool, project_id: &str, session: &NoteRefinementSession, conventions: &str) -> anyhow::Result<Value> {
    let mut notes = Vec::new();
    for item in &session.notes {
        if let Some(note) = project_notes::detail(db, project_id, &item.note_id).await? {
            notes.push(note);
        }
    }
    let ids: Vec<String> = notes.iter().map(|note| note.summary.id.clone()).collect();
    let links = ticket_links(db, project_id, &ids).await?;
    let open_tasks = sqlx::query(
        "select id, title, status, objective, external_identifier, kind, needs_design from project_tasks
          where project_id = $1 and status not in ('done','cancelled') order by updated_at desc, id asc limit 300",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let linked: Vec<String> = links.values().flatten().map(|ticket| ticket.id.clone()).collect();
    let linked_meta: HashMap<String, (Option<String>, Option<bool>)> = if linked.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, (String, Option<String>, Option<bool>)>("select id, kind, needs_design from project_tasks where project_id = $1 and id = any($2)")
            .bind(project_id)
            .bind(&linked)
            .fetch_all(db)
            .await?
            .into_iter()
            .map(|(id, kind, needs)| (id, (kind, needs)))
            .collect()
    };
    let mut related = Vec::new();
    for note in &notes {
        let note_id = &note.summary.id;
        for ticket in links.get(note_id).into_iter().flatten() {
            let meta = linked_meta.get(&ticket.id);
            related.push(json!({
                "id": ticket.id, "title": ticket.title, "status": ticket.status,
                "kind": ticket_kind(meta.and_then(|meta| meta.0.as_deref())),
                "needsDesign": meta.and_then(|meta| meta.1) == Some(true),
                "externalIdentifier": null, "source": "linked", "noteId": note_id,
            }));
        }
        let note_tokens = tokens(&format!("{} {}", note.summary.title, note.body));
        let mut ranked: Vec<(&sqlx::postgres::PgRow, usize)> = Vec::new();
        for task in &open_tasks {
            let id: String = task.try_get("id")?;
            if linked.contains(&id) {
                continue;
            }
            let title: Option<String> = task.try_get("title")?;
            let objective: Option<String> = task.try_get("objective")?;
            let haystack = tokens(&format!("{} {}", title.unwrap_or_default(), objective.unwrap_or_default()));
            let score = note_tokens.iter().filter(|token| haystack.contains(*token)).count();
            if score > 0 {
                ranked.push((task, score));
            }
        }
        ranked.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        for (task, _) in ranked.into_iter().take(8) {
            let kind: Option<String> = task.try_get("kind")?;
            related.push(json!({
                "id": task.try_get::<String, _>("id")?,
                "title": task.try_get::<Option<String>, _>("title")?.unwrap_or_default(),
                "status": task.try_get::<Option<String>, _>("status")?.unwrap_or_else(|| "backlog".into()),
                "kind": ticket_kind(kind.as_deref()),
                "needsDesign": task.try_get::<Option<bool>, _>("needs_design")? == Some(true),
                "externalIdentifier": task.try_get::<Option<String>, _>("external_identifier")?,
                "source": "related", "noteId": note_id,
            }));
        }
    }
    Ok(json!({ "session": session, "notes": notes, "relatedTickets": related, "conventions": conventions }))
}
