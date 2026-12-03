//! The refinement sessions of one PM conversation as it reads them: port of
//! `listRefinementSessions` in `apps/api/src/domain/note-refinement.ts`.
//! Starting, handing off and deciding a session run through the planning
//! service's turns and actions, so they stay in the TypeScript API.

use std::collections::HashMap;

use autopilot_contracts::domain::ProjectNoteStatus;
use autopilot_contracts::planning::{
    NoteRefinementItem, NoteRefinementProposal, NoteRefinementSession, NoteRefinementSessionStatus, NoteRefinementState, PlanningActionStatus,
    RefineIntent, RefinementDraftRevision, RefinementRevisionKind,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::db::{iso, stored_json, stored_object};
use crate::domain::project_notes::{known, ticket_links};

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
async fn refresh_refinement_session_state(db: &PgPool, session_id: &str) -> sqlx::Result<()> {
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
