use anyhow::Result;
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::delegations::{UpdateAuthor, WorkUpdateSent};
use autopilot_contracts::js;
use autopilot_contracts::note_text::project_note_title;
use autopilot_contracts::pending::ChatPointer;
use autopilot_contracts::planning::{BreakoutOpenInput, BreakoutReturnInput, BreakoutUpdateInput, NoteRefinementSession, PlanningActionInput, PlanningBreakout, RefineNoteProposal};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::domain::chat::planning_surface;
use crate::domain::delegations;
use crate::domain::ids::new_id;
use crate::domain::note_refinement::{self as refinement, OpenRefinement};
use crate::domain::planning;
use crate::domain::planning_actions::{self, changed, conversation, event, settings, thrown, Planning, Turn, PROPOSING};
use crate::domain::planning_turns::{self, Conversation};
use crate::domain::project_notes;
use crate::domain::tool_input::{self, Fields};
use crate::domain::work_updates::{self, NewUpdate, OfBreakout, Sender};

const DRAFT_FIELDS: [&str; 7] = ["title", "outcome", "boundaries", "acceptanceCriteria", "status", "designDecision", "designReason"];

fn refine_request_key(action: &Map<String, Value>) -> String {
    let digest = Sha256::digest(js::stringify(&Value::Object(action.clone())).as_bytes());
    format!("refine:{}", digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
}

async fn breakout(db: &PgPool, id: &str) -> Result<Option<PlanningBreakout>> {
    Ok(planning::breakouts(db, "id", id).await?.into_iter().next())
}

async fn breakout_for(db: &PgPool, conversation_id: &str) -> Result<Option<PlanningBreakout>> {
    planning::breakout_for_conversation(db, conversation_id).await
}

pub async fn open_breakout(p: &Planning<'_>, parent_id: &str, input: &Value) -> Result<PlanningBreakout> {
    let db = p.db();
    let parent = conversation(db, parent_id).await?;
    if parent.kind() != "pm" {
        return Err(thrown("A breakout can only start from a project-manager conversation."));
    }
    let body: BreakoutOpenInput = tool_input::parse(Some(input))?;
    let conversation_id = new_id("pconv");
    let breakout_id = new_id("pbreakout");
    let mut tx = db.begin().await?;
    sqlx::query("insert into planning_conversations(id,project_id,title,kind) values($1,$2,$3,'breakout')")
        .bind(&conversation_id)
        .bind(&parent.project_id)
        .bind(&body.title)
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into planning_breakouts(id,project_id,parent_conversation_id,conversation_id,title,problem) values($1,$2,$3,$4,$5,$6)")
        .bind(&breakout_id)
        .bind(&parent.project_id)
        .bind(parent_id)
        .bind(&conversation_id)
        .bind(&body.title)
        .bind(&body.problem)
        .execute(&mut *tx)
        .await?;
    let opened = json!({ "breakoutId": breakout_id, "conversationId": conversation_id, "title": body.title, "problem": body.problem });
    planning_turns::event_in(&mut tx, parent.surface(), parent_id, None, "breakout.opened", opened.as_object().unwrap()).await?;
    let linked = json!({ "breakoutId": breakout_id, "parentConversationId": parent_id, "parentConversationTitle": parent.title, "title": body.title, "problem": body.problem });
    planning_turns::event_in(&mut tx, ChatSurface::Breakout, &conversation_id, None, "breakout.linked", linked.as_object().unwrap()).await?;
    tx.commit().await?;
    changed(db, &parent.project_id, &parent.id).await?;
    breakout(db, &breakout_id).await?.ok_or_else(|| thrown("Could not open the breakout."))
}

struct Breakout {
    id: String,
    project_id: String,
    conversation_id: String,
    parent_id: String,
    title: String,
}

/// What a breakout tells its PM thread.
struct Findings {
    author: UpdateAuthor,
    summary: String,
    note_ids: Vec<String>,
    action_ids: Vec<String>,
}

/// The breakout, locked, while it has not returned.
async fn open_one(tx: &mut PgConnection, breakout_id: &str) -> Result<Breakout> {
    let row: Option<(String, String, String, String, String)> =
        sqlx::query_as("select project_id, conversation_id, parent_conversation_id, title, status from planning_breakouts where id=$1 for update").bind(breakout_id).fetch_optional(tx).await?;
    let Some((project_id, conversation_id, parent_id, title, status)) = row else { return Err(thrown("Breakout not found")) };
    if status != "open" {
        return Err(thrown("This breakout has already returned its findings."));
    }
    Ok(Breakout { id: breakout_id.to_string(), project_id, conversation_id, parent_id, title })
}

/// Refuses notes and proposals that are not the breakout's to pass on.
async fn findings(tx: &mut PgConnection, breakout: &Breakout, author: UpdateAuthor, summary: String, note_ids: &[String], action_ids: &[String]) -> Result<Findings> {
    let note_ids: Vec<String> = refinement::unique(note_ids).into_iter().cloned().collect();
    let action_ids: Vec<String> = refinement::unique(action_ids).into_iter().cloned().collect();
    if !note_ids.is_empty() {
        let found: Vec<String> = sqlx::query_scalar("select id from project_notes where project_id=$1 and id = any($2::text[])").bind(&breakout.project_id).bind(&note_ids).fetch_all(&mut *tx).await?;
        if found.len() != note_ids.len() {
            return Err(thrown("Every returned note must belong to this project."));
        }
    }
    if !action_ids.is_empty() {
        let found: Vec<String> = sqlx::query_scalar("select id from planning_actions where conversation_id=$1 and id = any($2::text[]) and action->>'kind'='create_task'")
            .bind(&breakout.conversation_id)
            .bind(&action_ids)
            .fetch_all(tx)
            .await?;
        if found.len() != action_ids.len() {
            return Err(thrown("Every returned ticket proposal must be a new-ticket proposal from this breakout."));
        }
    }
    Ok(Findings { author, summary, note_ids, action_ids })
}

/// Shows the findings in both chats and leaves them for the PM's next turn, unless they repeat an earlier update.
async fn tell_pm(tx: &mut PgConnection, breakout: &Breakout, findings: &Findings, request_key: Option<&str>, closing: bool) -> Result<WorkUpdateSent> {
    let Findings { author, summary, note_ids, action_ids } = findings;
    let (chat, kind) = delegations::listening_chat(tx, &breakout.project_id, breakout.parent_id.clone()).await?;
    let surface = planning_surface(kind.as_deref());
    let sent = work_updates::record(
        tx,
        &NewUpdate {
            sender: Sender { scope: &breakout.id, author: *author },
            request_key,
            project_id: &breakout.project_id,
            text: summary,
            delegation_id: None,
            workstream_id: None,
            run_id: None,
            breakout: Some(OfBreakout { id: &breakout.id, note_ids, action_ids, closing }),
            chat: &ChatPointer { surface: surface.as_str().into(), id: chat.clone() },
            wakes: true,
        },
    )
    .await?;
    if sent.duplicate {
        return Ok(sent);
    }
    let event = if closing { "breakout.returned" } else { "breakout.updated" };
    let mine = json!({ "breakoutId": breakout.id, "parentConversationId": breakout.parent_id, "summary": summary, "noteIds": note_ids, "actionIds": action_ids });
    planning_turns::event_in(tx, ChatSurface::Breakout, &breakout.conversation_id, None, event, mine.as_object().unwrap()).await?;
    let theirs = json!({ "breakoutId": breakout.id, "conversationId": breakout.conversation_id, "title": breakout.title, "summary": summary, "noteIds": note_ids, "actionIds": action_ids });
    planning_turns::event_in(tx, surface, &chat, None, event, theirs.as_object().unwrap()).await?;
    Ok(sent)
}

async fn told(db: &PgPool, sent: &Breakout) -> Result<PlanningBreakout> {
    changed(db, &sent.project_id, &sent.conversation_id).await?;
    changed(db, &sent.project_id, &sent.parent_id).await?;
    breakout(db, &sent.id).await?.ok_or_else(|| thrown("Breakout not found"))
}

/// Tells the PM what the breakout found so far. It stays open, and any number may follow.
pub async fn update_breakout(p: &Planning<'_>, breakout_id: &str, input: &Value) -> Result<PlanningBreakout> {
    let db = p.db();
    let mut tx = db.begin().await?;
    let breakout = open_one(&mut tx, breakout_id).await?;
    let body: BreakoutUpdateInput = tool_input::parse(Some(input))?;
    let findings = findings(&mut tx, &breakout, UpdateAuthor::User, body.summary, &body.note_ids, &body.action_ids).await?;
    update(&mut tx, &breakout, &findings, body.request_key.as_deref()).await?;
    tx.commit().await?;
    told(db, &breakout).await
}

/// The same from the breakout's own agent, in its words alone.
pub async fn update_from_agent(p: &Planning<'_>, breakout_id: &str, summary: String, request_key: Option<&str>) -> Result<WorkUpdateSent> {
    let db = p.db();
    let mut tx = db.begin().await?;
    let breakout = open_one(&mut tx, breakout_id).await?;
    let findings = Findings { author: UpdateAuthor::Agent, summary, note_ids: Vec::new(), action_ids: Vec::new() };
    let sent = update(&mut tx, &breakout, &findings, request_key).await?;
    tx.commit().await?;
    told(db, &breakout).await?;
    Ok(sent)
}

async fn update(tx: &mut PgConnection, breakout: &Breakout, findings: &Findings, request_key: Option<&str>) -> Result<WorkUpdateSent> {
    let sent = tell_pm(tx, breakout, findings, request_key, false).await?;
    if !sent.duplicate {
        sqlx::query("update planning_breakouts set updated_at=now() where id=$1").bind(&breakout.id).execute(tx).await?;
    }
    Ok(sent)
}

/// Tells the PM what the breakout found and closes it.
pub async fn return_breakout(p: &Planning<'_>, breakout_id: &str, input: &Value) -> Result<PlanningBreakout> {
    let db = p.db();
    let mut tx = db.begin().await?;
    let breakout = open_one(&mut tx, breakout_id).await?;
    let body: BreakoutReturnInput = tool_input::parse(Some(input))?;
    let findings = findings(&mut tx, &breakout, UpdateAuthor::User, body.summary, &body.note_ids, &body.action_ids).await?;
    tell_pm(&mut tx, &breakout, &findings, None, true).await?;
    sqlx::query("update planning_breakouts set status='returned',summary=$2,note_ids=$3::jsonb,action_ids=$4::jsonb,returned_at=now(),updated_at=now() where id=$1")
        .bind(breakout_id)
        .bind(&findings.summary)
        .bind(json!(findings.note_ids))
        .bind(json!(findings.action_ids))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    told(db, &breakout).await
}

async fn refinement_notes(db: &PgPool, project_id: &str, scope: Option<&[String]>) -> Result<Vec<autopilot_contracts::views::ProjectNoteView>> {
    let notes = refinement::scope_notes_for_refinement(db, project_id, scope).await?.map_err(thrown)?;
    if notes.is_empty() {
        return Err(thrown(if scope.is_some() { "None of those notes can be refined in this project." } else { "There are no unrefined notes in this project." }));
    }
    if let Some(blocked) = notes.iter().find(|note| {
        let status = note.summary.status.as_str();
        status == "dismissed" || (status == "archived" && note.summary.produced_tickets.is_empty())
    }) {
        let name = if blocked.summary.title.is_empty() { &blocked.summary.id } else { &blocked.summary.title };
        return Err(thrown(if blocked.summary.status.as_str() == "dismissed" {
            format!("The note \"{name}\" was dismissed. Restore it before refining it again.")
        } else {
            format!("The note \"{name}\" is archived. Restore it before refining it into a ticket.")
        }));
    }
    Ok(notes)
}

fn session_notes(session: &NoteRefinementSession) -> Value {
    Value::Array(
        session
            .notes
            .iter()
            .map(|note| json!({ "noteId": note.note_id, "title": note.title, "state": note.state, "producedTickets": note.produced_tickets }))
            .collect(),
    )
}

async fn create_working_session(p: &Planning<'_>, parent: &Conversation, notes: &[(String, String, String, bool)]) -> Result<Value> {
    let db = p.db();
    let title = format!(
        "Refine: {}{}",
        project_note_title(Some(&json!(notes[0].1)), Some(&json!(notes[0].2))),
        if notes.len() > 1 { format!(" +{} more", notes.len() - 1) } else { String::new() }
    );
    let problem = format!(
        "Refine {} into tickets by discussion, one ticket at a time. Nothing is created until the user decides.",
        if notes.len() == 1 { "this rough note".to_string() } else { format!("these {} rough notes", notes.len()) }
    );
    let opened = open_breakout(p, &parent.id, &json!({ "title": js::truncate(&title, 160), "problem": problem })).await?;
    let c = conversation(db, &opened.conversation_id).await?;
    let ids: Vec<String> = notes.iter().map(|note| note.0.clone()).collect();
    let session = refinement::create_refinement_session(db, &parent.project_id, &c.id, &ids).await?;
    for (id, _, _, promoted) in notes {
        if *promoted {
            refinement::mark_note_promoted_in_refinements(db, id).await?;
        }
    }
    let current = refinement::get_refinement_session(db, &parent.project_id, &c.id, &session.id).await?.ok_or_else(|| thrown("The refinement session could not be read back."))?;
    event(db, &c, None, "refinement.started", json!({ "sessionId": current.id, "reason": "Refine rough notes into planned work", "notes": session_notes(&current) })).await?;
    changed(db, &parent.project_id, &c.id).await?;
    Ok(json!({ "breakout": opened, "session": current }))
}

async fn hand_off(p: &Planning<'_>, parent: &Conversation, session_id: &str) -> Result<Value> {
    let db = p.db();
    let project_id = &parent.project_id;
    let session = refinement::get_refinement_session_by_id(db, project_id, session_id).await?;
    let Some(session) = session.filter(|session| session.conversation_id == parent.id) else {
        return Err(thrown("This refinement session is not in this project-manager conversation."));
    };
    let mut notes = Vec::new();
    for item in &session.notes {
        let row: Option<(String, String, Option<String>)> =
            sqlx::query_as("select id,title,body from project_notes where id=$1 and project_id=$2").bind(&item.note_id).bind(project_id).fetch_optional(db).await?;
        if let Some((id, title, body)) = row {
            notes.push((id, title, body.unwrap_or_default(), false));
        }
    }
    if notes.is_empty() {
        return Err(thrown("This refinement session has no notes to work."));
    }
    let title = format!(
        "Refine: {}{}",
        project_note_title(Some(&json!(notes[0].1)), Some(&json!(notes[0].2))),
        if notes.len() > 1 { format!(" +{} more", notes.len() - 1) } else { String::new() }
    );
    let problem = format!(
        "Refine {} into tickets by discussion, one ticket at a time. Nothing is created until the user decides.",
        if notes.len() == 1 { "this rough note".to_string() } else { format!("these {} rough notes", notes.len()) }
    );
    let opened = open_breakout(p, &parent.id, &json!({ "title": js::truncate(&title, 160), "problem": problem })).await?;
    let mut tx = db.begin().await?;
    let moved: Option<String> = sqlx::query_scalar("update note_refinement_sessions set conversation_id=$2, updated_at=now() where id=$1 and conversation_id=$3 returning id")
        .bind(session_id)
        .bind(&opened.conversation_id)
        .bind(&parent.id)
        .fetch_optional(&mut *tx)
        .await?;
    if moved.is_none() {
        return Err(thrown("This refinement session is no longer in this conversation."));
    }
    sqlx::query("update planning_actions set conversation_id=$2 where conversation_id=$1 and action->>'kind'='refine_note' and action->>'sessionId'=$3")
        .bind(&parent.id)
        .bind(&opened.conversation_id)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let c = conversation(db, &opened.conversation_id).await?;
    let current = refinement::get_refinement_session(db, project_id, &c.id, session_id).await?.ok_or_else(|| thrown("The refinement session could not be read back."))?;
    event(
        db,
        &c,
        None,
        "refinement.started",
        json!({ "sessionId": current.id, "reason": "Moved from the project-manager conversation", "handedOffFrom": parent.id, "notes": session_notes(&current) }),
    )
    .await?;
    changed(db, project_id, &parent.id).await?;
    changed(db, project_id, &opened.conversation_id).await?;
    Ok(json!({ "breakout": opened, "session": current }))
}

async fn open_working_session(p: &Planning<'_>, parent: &Conversation, open: &OpenRefinement) -> Result<Value> {
    let db = p.db();
    if open.conversation_kind == "breakout" {
        let found = breakout_for(db, &open.conversation_id).await?;
        let session = refinement::get_refinement_session(db, &parent.project_id, &open.conversation_id, &open.id).await?;
        return match (found, session) {
            (Some(found), Some(session)) => Ok(json!({ "breakout": found, "session": session })),
            _ => Err(thrown("The refinement session's working conversation is missing.")),
        };
    }
    if open.conversation_id != parent.id {
        return Err(thrown("This refinement session belongs to another project-manager conversation."));
    }
    hand_off(p, parent, &open.id).await
}

pub async fn start_refinement_session(p: &Planning<'_>, parent_id: &str, input: &Value) -> Result<Value> {
    let mut fields = Fields::new(Some(input).filter(|input| !input.is_null()));
    let note_ids = note_id_list(&mut fields, "noteIds", 50)?;
    fields.finish()?;
    let db = p.db();
    let parent = conversation(db, parent_id).await?;
    if parent.kind() != "pm" {
        return Err(thrown("A refinement session can only start from a project-manager conversation."));
    }
    let notes = refinement_notes(db, &parent.project_id, note_ids.as_deref()).await?;
    let ids: Vec<String> = notes.iter().map(|note| note.summary.id.clone()).collect();
    let open = refinement::open_refinements_for_notes(db, &parent.project_id, &ids).await?;
    let mut sorted = ids.clone();
    sorted.sort();
    sorted.dedup();
    if let Some(exact) = open.iter().find(|session| {
        let mut held = session.note_ids.clone();
        held.sort();
        held.dedup();
        held == sorted
    }) {
        return open_working_session(p, &parent, exact).await;
    }
    if open.iter().any(|session| session.note_ids.iter().any(|id| ids.contains(id))) {
        return Err(thrown("Some of those notes are already in an open refinement session. Open that session instead of starting another one."));
    }
    let scoped: Vec<(String, String, String, bool)> =
        notes.iter().map(|note| (note.summary.id.clone(), note.summary.title.clone(), note.body.clone(), !note.summary.produced_tickets.is_empty())).collect();
    create_working_session(p, &parent, &scoped).await
}

fn note_id_list(fields: &mut Fields<'_>, key: &str, max: usize) -> Result<Option<Vec<String>>> {
    let Some(value) = fields.raw(key) else { return Ok(None) };
    let Some(items) = value.as_array() else {
        fields.issues.push(json!({ "expected": "array", "code": "invalid_type", "path": [key], "message": format!("Invalid input: expected array, received {}", if value.is_null() { "null" } else { "object" }) }));
        return Ok(None);
    };
    if items.is_empty() {
        fields.issues.push(json!({ "origin": "array", "code": "too_small", "minimum": 1, "inclusive": true, "path": [key], "message": "Too small: expected array to have >=1 items" }));
    }
    if items.len() > max {
        fields.issues.push(json!({ "origin": "array", "code": "too_big", "maximum": max, "inclusive": true, "path": [key], "message": format!("Too big: expected array to have <={max} items") }));
    }
    let mut ids = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let text = item.as_str().map(js::trim).unwrap_or_default();
        if item.as_str().is_none() || text.is_empty() || js::length(text) > 120 {
            fields.issues.push(json!({ "code": "invalid_type", "path": [key, index], "message": "Invalid input" }));
            continue;
        }
        ids.push(text.to_string());
    }
    Ok(Some(ids))
}

pub async fn open_refinement_session(p: &Planning<'_>, conversation_id: &str, session_id: &str) -> Result<Value> {
    let db = p.db();
    let parent = conversation(db, conversation_id).await?;
    let session = refinement::get_refinement_session_by_id(db, &parent.project_id, session_id).await?.ok_or_else(|| thrown("Unknown refinement session for this project."))?;
    let owner: Option<Option<String>> = sqlx::query_scalar("select kind from planning_conversations where id=$1").bind(&session.conversation_id).fetch_optional(db).await?;
    let Some(owner) = owner else { return Err(thrown("The refinement session's conversation is missing.")) };
    match owner.as_deref() {
        Some("breakout") => {
            let found = breakout_for(db, &session.conversation_id).await?.ok_or_else(|| thrown("The refinement session's breakout is missing."))?;
            Ok(json!({ "breakout": found, "session": session }))
        }
        Some("mcp") => Err(thrown("This refinement session belongs to an external proposal surface.")),
        _ if parent.kind() != "pm" || session.conversation_id != conversation_id => Err(thrown("This refinement session belongs to another project-manager conversation.")),
        _ => hand_off(p, &parent, session_id).await,
    }
}

fn draft_from_value(value: Option<&Value>, path: &str, fields: &mut Fields<'_>) -> Option<Map<String, Value>> {
    let mut candidate = value.and_then(Value::as_object).cloned().unwrap_or_default();
    candidate.insert("noteId".into(), json!("draft"));
    candidate.remove("intent");
    candidate.remove("targetTaskId");
    match autopilot_contracts::parse::<RefineNoteProposal>(&Value::Object(candidate)) {
        Ok(parsed) => {
            let mut draft = serde_json::to_value(parsed).ok()?.as_object().cloned().unwrap_or_default();
            draft.remove("noteId");
            draft.remove("intent");
            draft.remove("targetTaskId");
            Some(draft)
        }
        Err(err) => {
            fields.nested(path, &err.issues);
            None
        }
    }
}

async fn pending_draft(db: &PgPool, c: &Conversation, session_id: &str, action_id: &str) -> Result<Map<String, Value>> {
    let row: Option<(String, Value)> = sqlx::query_as("select status, action from planning_actions where id=$1 and conversation_id=$2").bind(action_id).bind(&c.id).fetch_optional(db).await?;
    let Some((status, action)) = row else { return Err(thrown("That draft is not part of this refinement session.")) };
    let action = crate::db::stored_json(&action);
    if action.get("kind").and_then(Value::as_str) != Some("refine_note") || action.get("sessionId").and_then(Value::as_str) != Some(session_id) {
        return Err(thrown("That draft is not part of this refinement session."));
    }
    if status != "pending" || planning_actions::busy(action_id) {
        return Err(thrown(format!("That draft is already {} and can no longer change.", if status == "pending" { "being decided" } else { &status })));
    }
    let parsed: PlanningActionInput = tool_input::parse(Some(&action))?;
    Ok(serde_json::to_value(parsed)?.as_object().cloned().unwrap_or_default())
}

async fn draft_result(db: &PgPool, project_id: &str, c: &Conversation, session_id: &str, mut result: Map<String, Value>) -> Result<Value> {
    refinement::refresh_refinement_session_state(db, session_id).await?;
    changed(db, project_id, &c.id).await?;
    result.insert("session".into(), json!(refinement::get_refinement_session(db, project_id, &c.id, session_id).await?));
    result.insert("message".into(), json!("The draft changed. Nothing was created; the user still decides."));
    Ok(json!({ "ok": true, "result": result }))
}

fn draft_from(before: &Map<String, Value>, draft: &Map<String, Value>) -> Result<Map<String, Value>> {
    if before.get("intent").and_then(Value::as_str) != Some("create") {
        return Err(thrown("Only a draft for a new ticket can be split or merged; an update targets one linked ticket."));
    }
    let mut proposal = Map::new();
    proposal.insert("noteId".into(), before.get("noteId").cloned().unwrap_or(Value::Null));
    proposal.insert("intent".into(), json!("create"));
    proposal.extend(draft.clone());
    Ok(proposal)
}

async fn propose_refinement(db: &PgPool, t: &Turn, c: &Conversation, session: &NoteRefinementSession, proposals: &[Map<String, Value>]) -> Result<Value> {
    let project_id = &t.project_id;
    let mut prepared = Vec::new();
    for proposal in proposals {
        let note_id = js::to_string(proposal.get("noteId")).unwrap_or_default();
        let item = session.notes.iter().find(|item| item.note_id == note_id).ok_or_else(|| thrown("This note is not part of the refinement session."))?;
        let note = project_notes::detail(db, project_id, &note_id).await?.ok_or_else(|| thrown("Unknown note for this project."))?;
        let name = if note.summary.title.is_empty() { &note.summary.id } else { &note.summary.title };
        let status = note.summary.status.as_str();
        if status == "dismissed" {
            return Err(thrown(format!("The note \"{name}\" was dismissed and cannot be proposed.")));
        }
        if status == "archived" && note.summary.produced_tickets.is_empty() {
            return Err(thrown(format!("The note \"{name}\" is archived. Restore it before refining it.")));
        }
        let intent = proposal.get("intent").and_then(Value::as_str).unwrap_or("create");
        let target = proposal.get("targetTaskId").and_then(Value::as_str).filter(|target| !target.is_empty());
        if !note.summary.produced_tickets.is_empty() {
            if intent != "update" {
                return Err(thrown(format!(
                    "The note \"{name}\" was already promoted. Propose an update to one of its linked tickets instead of duplicating it."
                )));
            }
            if !target.is_some_and(|target| note.summary.produced_tickets.iter().any(|ticket| ticket.id == target)) {
                let choices = note.summary.produced_tickets.iter().map(|ticket| format!("{} ({})", ticket.title, ticket.id)).collect::<Vec<_>>().join(", ");
                return Err(thrown(format!("Choose one of the note's linked tickets as the update target: {choices}.")));
            }
        } else {
            if intent == "update" {
                return Err(thrown("This note has not produced a ticket yet, so propose a new ticket instead."));
            }
            if target.is_some() {
                return Err(thrown("A new ticket proposal must not name an existing target ticket."));
            }
        }
        let mut action = Map::new();
        action.insert("kind".into(), json!("refine_note"));
        action.insert("sessionId".into(), json!(session.id));
        action.insert("noteId".into(), json!(note_id));
        action.insert("intent".into(), json!(intent));
        if let Some(target) = target {
            action.insert("targetTaskId".into(), json!(target));
        }
        for key in ["title", "outcome", "boundaries", "acceptanceCriteria", "status", "designDecision", "designReason"] {
            action.insert(key.into(), proposal.get(key).cloned().unwrap_or(Value::Null));
        }
        let title = if !item.title.is_empty() {
            item.title.clone()
        } else if !note.summary.title.is_empty() {
            note.summary.title.clone()
        } else {
            "note".to_string()
        };
        let key = refine_request_key(&action);
        prepared.push((intent == "update", target.map(str::to_string), title, action, key));
    }
    let mut action_ids = Vec::new();
    for (update, target, title, action, key) in prepared {
        let existing: Option<String> = sqlx::query_scalar("select id from planning_actions where conversation_id=$1 and request_key=$2").bind(&c.id).bind(&key).fetch_optional(db).await?;
        if let Some(existing) = existing {
            action_ids.push(existing);
            continue;
        }
        let action_id = new_id("paction");
        sqlx::query(
            "insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason,expected_updated_at,project_task_id)
             values($1,$2,$3,$4,$5::jsonb,$6,(select updated_at from project_tasks where id=$7),$7)",
        )
        .bind(&action_id)
        .bind(&c.id)
        .bind(&t.id)
        .bind(&key)
        .bind(Value::Object(action.clone()))
        .bind(if update { "Update the linked ticket instead of duplicating it" } else { "One independently valuable outcome from the note" })
        .bind(&target)
        .execute(db)
        .await?;
        let reason = if update { format!("Refine {title} into an update of its linked ticket") } else { format!("Refine {title} into one planned ticket") };
        event(db, c, Some(&t.id), "action.proposed", json!({ "actionId": action_id, "reason": reason, "action": action })).await?;
        action_ids.push(action_id);
    }
    refinement::refresh_refinement_session_state(db, &session.id).await?;
    changed(db, project_id, &c.id).await?;
    Ok(json!({
        "ok": true,
        "result": {
            "sessionId": session.id,
            "actionIds": action_ids,
            "session": refinement::get_refinement_session(db, project_id, &c.id, &session.id).await?,
            "message": "Proposals are pending. Approve each one, or approve a selection, to create exactly one ticket per proposal.",
        }
    }))
}

fn ids_of(answer: &Value) -> Vec<String> {
    answer.pointer("/result/actionIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

pub async fn decide_refinement(p: &Planning<'_>, conversation_id: &str, session_id: &str, approve: bool, action_ids: Option<&[String]>, by: &str) -> Result<Value> {
    let db = p.db();
    let c = conversation(db, conversation_id).await?;
    if refinement::get_refinement_session(db, &c.project_id, conversation_id, session_id).await?.is_none() {
        return Err(thrown("Unknown refinement session for this conversation."));
    }
    let selected: Option<Vec<String>> = action_ids.filter(|ids| !ids.is_empty()).map(|ids| refinement::unique(ids).into_iter().cloned().collect());
    let rows: Vec<String> = sqlx::query_scalar(
        "select id from planning_actions where conversation_id = $1 and status = 'pending' and action->>'kind' = 'refine_note' and action->>'sessionId' = $2
           and ($3::text[] is null or id = any($3::text[])) order by created_at asc, id asc",
    )
    .bind(conversation_id)
    .bind(session_id)
    .bind(&selected)
    .fetch_all(db)
    .await?;
    if let Some(ids) = action_ids {
        if rows.len() != refinement::unique(ids).len() {
            return Err(thrown("Every selected proposal must still be pending in this refinement session."));
        }
    }
    let mut results = Vec::new();
    for id in rows {
        let outcome = if approve { planning_actions::apply_action(p, &id, by).await } else { planning_actions::dismiss(p, &id, by).await.map(|_| json!({ "ok": true })) };
        results.push(match outcome {
            Ok(result) if !approve => {
                let _ = result;
                json!({ "actionId": id, "ok": true })
            }
            Ok(result) if result["ok"] == Value::Bool(true) => json!({ "actionId": id, "ok": true, "result": result }),
            Ok(result) => json!({ "actionId": id, "ok": false, "error": result.get("error") }),
            Err(err) => json!({ "actionId": id, "ok": false, "error": err.to_string() }),
        });
    }
    refinement::refresh_refinement_session_state(db, session_id).await?;
    Ok(json!({
        "sessionId": session_id,
        "decision": if approve { "approve" } else { "reject" },
        "results": results,
        "session": refinement::get_refinement_session(db, &c.project_id, conversation_id, session_id).await?,
    }))
}

fn decision(fields: &mut Fields<'_>) -> Option<bool> {
    match fields.raw("decision").and_then(Value::as_str) {
        Some("approve") => Some(true),
        Some("reject") => Some(false),
        _ => {
            fields.issues.push(json!({ "code": "invalid_value", "values": ["approve", "reject"], "path": ["decision"], "message": "Invalid option: expected one of \"approve\"|\"reject\"" }));
            None
        }
    }
}

pub async fn refine_tool(p: &Planning<'_>, t: &Turn, c: &Conversation, raw: Option<&Value>) -> Result<Value> {
    let db = p.db();
    let project_id = &t.project_id;
    let empty = json!({});
    let input = raw.filter(|raw| !raw.is_null()).unwrap_or(&empty);
    let mut fields = Fields::new(Some(input));
    let operation = fields.raw("operation").and_then(Value::as_str).unwrap_or_default().to_string();
    let known = ["start", "context", "propose", "revise", "split", "merge", "drop", "dismiss_note", "decide"];
    if !known.contains(&operation.as_str()) {
        return Err(tool_input::zod_error(vec![json!({ "code": "invalid_union", "errors": [], "note": "No matching discriminator", "discriminator": "operation", "options": known, "path": ["operation"], "message": format!("Invalid discriminator value. Expected {}", known.iter().map(|option| format!("'{option}'")).collect::<Vec<_>>().join(" | ")) })]));
    }
    if operation == "start" {
        let note_ids = note_id_list(&mut fields, "noteIds", 50)?;
        let mode = fields.text_or("mode", false, 0, 20, "named");
        fields.text_or("reason", true, 1, 500, "Refine rough notes into planned work");
        fields.finish()?;
        if c.kind() == "breakout" {
            return Err(thrown("This breakout can only work refinement sessions the user started; it cannot start one."));
        }
        let scope = match (mode.as_str(), note_ids) {
            ("named", Some(ids)) => json!({ "noteIds": ids }),
            _ => json!({}),
        };
        let started = start_refinement_session(p, &c.id, &scope).await?;
        let session: NoteRefinementSession = serde_json::from_value(started["session"].clone())?;
        let conventions = settings(db, project_id).await?.instructions.unwrap_or_default();
        let mut context = refinement::load_refinement_context(db, project_id, &session, &conventions).await?;
        context["breakout"] = started["breakout"].clone();
        return Ok(json!({ "ok": true, "result": context }));
    }
    let session_id = fields.text("sessionId", true, 1, 120, false).unwrap_or_default();
    let mut payload = Map::new();
    match operation.as_str() {
        "propose" => {
            let proposals = fields.raw("proposals").and_then(Value::as_array).cloned().unwrap_or_default();
            if proposals.is_empty() || proposals.len() > 20 {
                fields.issues.push(json!({ "code": "too_small", "path": ["proposals"], "message": "Expected between 1 and 20 proposals" }));
            }
            let mut parsed = Vec::new();
            for (index, proposal) in proposals.iter().enumerate() {
                match autopilot_contracts::parse::<RefineNoteProposal>(proposal) {
                    Ok(proposal) => parsed.push(serde_json::to_value(proposal)?),
                    Err(err) => fields.nested(&format!("proposals.{index}"), &err.issues),
                }
            }
            payload.insert("proposals".into(), Value::Array(parsed));
        }
        "revise" | "split" | "drop" => {
            payload.insert("actionId".into(), json!(fields.text("actionId", true, 1, 120, false)));
            payload.insert("reason".into(), json!(fields.text("reason", true, 1, 1000, false)));
        }
        "merge" => {
            payload.insert("reason".into(), json!(fields.text("reason", true, 1, 1000, false)));
        }
        "dismiss_note" => {
            payload.insert("noteId".into(), json!(fields.text("noteId", true, 1, 120, false)));
            payload.insert("reason".into(), json!(fields.text("reason", true, 1, 2000, false)));
        }
        "decide" => {
            payload.insert("approve".into(), json!(decision(&mut fields)));
            if let Some(ids) = note_id_list(&mut fields, "actionIds", usize::MAX)? {
                payload.insert("actionIds".into(), json!(ids));
            }
        }
        _ => {}
    }
    let mut drafts: Vec<Map<String, Value>> = Vec::new();
    if operation == "split" {
        let raw_drafts = fields.raw("drafts").and_then(Value::as_array).cloned().unwrap_or_default();
        if raw_drafts.len() < 2 || raw_drafts.len() > 8 {
            fields.issues.push(json!({ "code": "too_small", "path": ["drafts"], "message": "Expected between 2 and 8 drafts" }));
        }
        for (index, draft) in raw_drafts.iter().enumerate() {
            if let Some(draft) = draft_from_value(Some(draft), &format!("drafts.{index}"), &mut fields) {
                drafts.push(draft);
            }
        }
    }
    let mut merge_ids = Vec::new();
    if operation == "merge" {
        merge_ids = note_id_list(&mut fields, "actionIds", 8)?.unwrap_or_default();
        if merge_ids.len() < 2 {
            fields.issues.push(json!({ "origin": "array", "code": "too_small", "minimum": 2, "inclusive": true, "path": ["actionIds"], "message": "Too small: expected array to have >=2 items" }));
        }
        if let Some(draft) = draft_from_value(fields.raw("draft"), "draft", &mut fields) {
            drafts.push(draft);
        }
    }
    let changes = fields.raw("changes").and_then(Value::as_object).cloned().unwrap_or_default();
    if operation == "revise" && !DRAFT_FIELDS.iter().any(|field| changes.get(*field).is_some_and(|value| !value.is_null())) {
        fields.issues.push(json!({ "code": "custom", "path": ["changes"], "message": "Name at least one draft field to change." }));
    }
    fields.finish()?;
    let session = refinement::get_refinement_session(db, project_id, &c.id, &session_id).await?.ok_or_else(|| thrown("Unknown refinement session for this conversation."))?;
    let text = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    match operation.as_str() {
        "context" => {
            let conventions = settings(db, project_id).await?.instructions.unwrap_or_default();
            Ok(json!({ "ok": true, "result": refinement::load_refinement_context(db, project_id, &session, &conventions).await? }))
        }
        "propose" => {
            let _one = PROPOSING.lock().await;
            let proposals: Vec<Map<String, Value>> = payload["proposals"].as_array().into_iter().flatten().filter_map(|value| value.as_object().cloned()).collect();
            propose_refinement(db, t, c, &session, &proposals).await
        }
        "revise" => {
            let _one = PROPOSING.lock().await;
            let action_id = text("actionId");
            let before = pending_draft(db, c, &session.id, &action_id).await?;
            let mut merged = before.clone();
            for field in DRAFT_FIELDS {
                if let Some(value) = changes.get(field).filter(|value| !value.is_null()) {
                    merged.insert(field.into(), value.clone());
                }
            }
            let after: PlanningActionInput = tool_input::parse(Some(&Value::Object(merged)))?;
            let after = serde_json::to_value(after)?.as_object().cloned().unwrap_or_default();
            let changed_fields: Vec<&str> =
                DRAFT_FIELDS.iter().copied().filter(|field| before.get(*field).unwrap_or(&Value::Null) != after.get(*field).unwrap_or(&Value::Null)).collect();
            if changed_fields.is_empty() {
                return Err(thrown("That revision changes nothing in the draft."));
            }
            let updated: Option<String> = sqlx::query_scalar("update planning_actions set action = $2::jsonb, request_key = $3 where id = $1 and status = 'pending' returning id")
                .bind(&action_id)
                .bind(Value::Object(after.clone()))
                .bind(refine_request_key(&after))
                .fetch_optional(db)
                .await?;
            if updated.is_none() {
                return Err(thrown("That draft is no longer pending and can no longer change."));
            }
            refinement::record_draft_revision(db, &session.id, &action_id, "revised", &text("reason"), &changed_fields, &[]).await?;
            changed(db, project_id, &c.id).await?;
            let mut result = Map::new();
            result.insert("actionId".into(), json!(action_id));
            result.insert("changed".into(), json!(changed_fields));
            draft_result(db, project_id, c, &session.id, result).await
        }
        "split" => {
            let _one = PROPOSING.lock().await;
            let action_id = text("actionId");
            let reason = text("reason");
            let before = pending_draft(db, c, &session.id, &action_id).await?;
            let proposals = drafts.iter().map(|draft| draft_from(&before, draft)).collect::<Result<Vec<_>>>()?;
            let created = ids_of(&propose_refinement(db, t, c, &session, &proposals).await?);
            if refinement::unique(&created).len() != proposals.len() || created.contains(&action_id) {
                return Err(thrown("A split must produce distinct drafts; two of them are identical or the same as the original."));
            }
            planning::supersede_action(db, &action_id, &format!("Split: {reason}"), created.first().map(String::as_str)).await?;
            refinement::record_draft_revision(db, &session.id, &action_id, "split", &reason, &[], &created).await?;
            for id in &created {
                refinement::record_draft_revision(db, &session.id, id, "split", &reason, &[], std::slice::from_ref(&action_id)).await?;
            }
            changed(db, project_id, &c.id).await?;
            let mut result = Map::new();
            result.insert("replaced".into(), json!([action_id]));
            result.insert("actionIds".into(), json!(created));
            draft_result(db, project_id, c, &session.id, result).await
        }
        "merge" => {
            let _one = PROPOSING.lock().await;
            let reason = text("reason");
            let ids: Vec<String> = refinement::unique(&merge_ids).into_iter().cloned().collect();
            if ids.len() < 2 {
                return Err(thrown("A merge needs at least two different drafts."));
            }
            let mut originals = Vec::new();
            for id in &ids {
                originals.push(pending_draft(db, c, &session.id, id).await?);
            }
            let first_note = originals[0].get("noteId").cloned();
            if originals.iter().any(|draft| draft.get("noteId").cloned() != first_note) {
                return Err(thrown("Only drafts from the same note can be merged, so the ticket keeps one source note."));
            }
            let proposal = draft_from(&originals[0], drafts.first().unwrap_or(&Map::new()))?;
            for draft in &originals {
                draft_from(draft, &Map::new())?;
            }
            let created = ids_of(&propose_refinement(db, t, c, &session, &[proposal]).await?).into_iter().next().unwrap_or_default();
            if ids.contains(&created) {
                return Err(thrown("The merged draft is identical to one of the originals; change it or revise that draft instead."));
            }
            for id in &ids {
                planning::supersede_action(db, id, &format!("Merged: {reason}"), Some(&created)).await?;
                refinement::record_draft_revision(db, &session.id, id, "merged", &reason, &[], std::slice::from_ref(&created)).await?;
            }
            refinement::record_draft_revision(db, &session.id, &created, "merged", &reason, &[], &ids).await?;
            changed(db, project_id, &c.id).await?;
            let mut result = Map::new();
            result.insert("replaced".into(), json!(ids));
            result.insert("actionIds".into(), json!([created]));
            draft_result(db, project_id, c, &session.id, result).await
        }
        "drop" => {
            let _one = PROPOSING.lock().await;
            let action_id = text("actionId");
            let reason = text("reason");
            pending_draft(db, c, &session.id, &action_id).await?;
            planning::supersede_action(db, &action_id, &format!("Dropped: {reason}"), None).await?;
            refinement::record_draft_revision(db, &session.id, &action_id, "dropped", &reason, &[], &[]).await?;
            refinement::refresh_refinement_session_state(db, &session.id).await?;
            let mut result = Map::new();
            result.insert("dropped".into(), json!(action_id));
            draft_result(db, &c.project_id, c, &session.id, result).await
        }
        "dismiss_note" => {
            let note_id = text("noteId");
            let reason = text("reason");
            let note = refinement::dismiss_note_in_refinement(db, project_id, &c.id, &session.id, &note_id, &reason).await?.map_err(thrown)?;
            let pending: Vec<String> = sqlx::query_scalar(
                "select id from planning_actions where conversation_id = $1 and status = 'pending' and action->>'kind' = 'refine_note' and action->>'sessionId' = $2 and action->>'noteId' = $3",
            )
            .bind(&c.id)
            .bind(&session.id)
            .bind(&note_id)
            .fetch_all(db)
            .await?;
            for id in pending {
                planning::supersede_action(db, &id, "The note was dismissed from this refinement session, so its proposal can no longer create a ticket.", None).await?;
            }
            refinement::refresh_refinement_session_state(db, &session.id).await?;
            event(db, c, Some(&t.id), "refinement.note_dismissed", json!({ "sessionId": session.id, "noteId": note_id, "reason": reason })).await?;
            changed(db, project_id, &c.id).await?;
            let current = refinement::get_refinement_session(db, project_id, &c.id, &session.id).await?;
            Ok(json!({ "ok": true, "result": { "note": note, "session": current } }))
        }
        _ => {
            let approve = payload.get("approve").and_then(Value::as_bool).unwrap_or(false);
            let ids: Option<Vec<String>> = payload.get("actionIds").and_then(|ids| serde_json::from_value(ids.clone()).ok());
            let decided = decide_refinement(p, &c.id, &session.id, approve, ids.as_deref(), &planning_actions::pm_actor(&c.id)).await?;
            let results = decided["results"].as_array().cloned().unwrap_or_default();
            let applied = results.iter().filter(|entry| entry["ok"] == Value::Bool(true)).count();
            event(
                db,
                c,
                Some(&t.id),
                "refinement.decided",
                json!({
                    "sessionId": session.id,
                    "decision": if approve { "approve" } else { "reject" },
                    "actionIds": results.iter().map(|entry| entry["actionId"].clone()).collect::<Vec<_>>(),
                    "applied": applied,
                    "failed": results.len() - applied,
                }),
            )
            .await?;
            changed(db, project_id, &c.id).await?;
            Ok(json!({ "ok": true, "result": decided }))
        }
    }
}
