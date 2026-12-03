//! The board commands that ask the project's workflow for a design ticket
//! (`design.requested`), with `AUTOPILOT_PLUGIN_HOST=rust`: `projectTask.create`,
//! `projectTask.reenableDesign`, `projectNote.refineCreate` and
//! `refineUpdate`. Port of those cases of `CommandService` in
//! `apps/api/src/domain/commands.ts`, which keeps them for its in-process
//! callers and for `typescript`.

use anyhow::Result;
use autopilot_contracts::applications::project_application;
use autopilot_contracts::commands::{CommandInput, ProjectNoteRefineCreate, ProjectNoteRefineUpdate, ProjectTaskCreate};
use autopilot_contracts::domain::{MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE};
use autopilot_contracts::js;
use autopilot_contracts::planning::{refinement_ticket_objective, DesignDecision};
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, Row};

use crate::domain::design_tickets::{next_order, reenable_design_gate, request_design_ticket};
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::{project_notes, project_tasks};
use crate::stream;

pub async fn execute(reach: &Reach<'_>, command: &CommandInput) -> Result<Result<Value, String>> {
    match command {
        CommandInput::ProjectTaskCreate(input) => create_project_task(reach, input).await,
        CommandInput::ProjectTaskReenableDesign(input) => reenable_design_gate(reach, &input.task_id).await,
        CommandInput::ProjectNoteRefineCreate(input) => refine_create(reach, input).await,
        CommandInput::ProjectNoteRefineUpdate(input) => refine_update(reach, input).await,
        other => anyhow::bail!("{} is not a hosted command", other.kind()),
    }
}

fn wire(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn trimmed(value: &Option<String>) -> Option<String> {
    value.as_deref().map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

async fn hint(reach: &Reach<'_>, kinds: &[StreamHintKind], notes: Option<&str>) -> Result<()> {
    let mut conn = reach.db.acquire().await?;
    if let Some(project_id) = notes {
        project_notes::announce(&mut conn, project_id).await?;
    }
    for kind in kinds {
        stream::publish_hint(&mut conn, *kind).await?;
    }
    Ok(())
}

/// `projectTask.create`. A Needs-design ticket asks the workflow for its
/// design ticket; a refused request removes the feature again, since the
/// two are one planning gesture.
async fn create_project_task(reach: &Reach<'_>, payload: &ProjectTaskCreate) -> Result<Result<Value, String>> {
    let db = reach.db;
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&payload.project_id).fetch_optional(db).await?;
    let Some(configuration) = configuration else { return Ok(Err("Unknown project".into())) };
    let task_id = new_id("ptask");
    let status = wire(&payload.status).as_str().unwrap_or("backlog").to_string();
    let sort_order = next_order(db, &status).await?;
    if wire(&payload.kind) == "design" {
        return Ok(Err("Design tickets are created from a feature ticket's Needs design flag so they always record the feature they serve.".into()));
    }
    if let Some(application) = payload.application_id.as_deref().filter(|id| !id.is_empty()) {
        if project_application(&crate::db::stored_json(&configuration), Some(application)).is_none() {
            return Ok(Err(format!("\"{application}\" is not one of this project's applications.")));
        }
    }
    let inserted = sqlx::query(
        "insert into project_tasks
           (id, project_id, title, objective, status, sort_order, kind, external_source, external_id,
            external_identifier, external_number, external_url,
            assignee_id, assignee_name, assignee_email, application_id)
         values ($1,$2,$3,$4,$5,$6,'feature',$7,$8,$9,$10,$11,$12,$13,$14,$15)",
    )
    .bind(&task_id)
    .bind(&payload.project_id)
    .bind(js::trim(&payload.title))
    .bind(&payload.objective)
    .bind(&status)
    .bind(sort_order)
    .bind(trimmed(&payload.external_source))
    .bind(trimmed(&payload.external_id))
    .bind(trimmed(&payload.external_identifier))
    .bind(payload.external_number)
    .bind(trimmed(&payload.external_url))
    .bind(trimmed(&payload.assignee_id))
    .bind(trimmed(&payload.assignee_name))
    .bind(trimmed(&payload.assignee_email))
    .bind(&payload.application_id)
    .execute(db)
    .await;
    if let Err(err) = inserted {
        return Ok(Err(err.to_string()));
    }
    if payload.needs_design {
        let mut input = Map::new();
        input.insert("featureTaskId".into(), json!(task_id));
        input.insert("title".into(), json!(format!("Design: {}", js::trim(&payload.title))));
        for (key, value) in [
            ("intent", payload.design_intent.as_ref().map(wire)),
            ("mode", payload.design_mode.as_ref().map(wire)),
            ("packId", payload.design_pack_id.clone().map(Value::String)),
            ("count", payload.design_count.map(Value::from)),
        ] {
            if let Some(value) = value {
                input.insert(key.into(), value);
            }
        }
        input.insert("context".into(), payload.design_context.as_ref().map(wire).unwrap_or(Value::Null));
        if let Err(error) = request_design_ticket(reach, None, &payload.project_id, Value::Object(input)).await? {
            sqlx::query("delete from project_tasks where id = $1").bind(&task_id).execute(db).await?;
            return Ok(Err(error));
        }
    }
    hint(reach, &[StreamHintKind::Board], None).await?;
    let mut result = project_tasks::task_result(db, &task_id, &payload.project_id).await?;
    result["projectId"] = json!(payload.project_id);
    Ok(Ok(result))
}

/// What a refinement proposal's ticket says, or why it cannot be made.
fn refinement_objective(title: &str, outcome: &str, boundaries: &str, criteria: &str, decision: DesignDecision, reason: &str) -> Result<String, String> {
    let (title, outcome, boundaries, criteria, reason) = (js::trim(title), js::trim(outcome), js::trim(boundaries), js::trim(criteria), js::trim(reason));
    if title.is_empty() {
        return Err("A ticket title is required.".into());
    }
    if js::length(title) > MAX_PROJECT_NOTE_TITLE {
        return Err(format!("A ticket title can be at most {MAX_PROJECT_NOTE_TITLE} characters."));
    }
    if outcome.is_empty() || boundaries.is_empty() || criteria.is_empty() {
        return Err("A ticket needs an outcome, boundaries and acceptance criteria.".into());
    }
    if reason.is_empty() {
        return Err("Explain why design is or is not required.".into());
    }
    let objective = refinement_ticket_objective(outcome, boundaries, criteria, Some((decision, reason)));
    if js::length(&objective) > MAX_PROJECT_NOTE_BODY {
        return Err(format!("A ticket objective can be at most {MAX_PROJECT_NOTE_BODY} characters."));
    }
    Ok(objective)
}

/// Ask for the design ticket inside the refinement's transaction, so a
/// refused request rolls the ticket and the note back with it.
async fn design_in(reach: &Reach<'_>, tx: &mut PgConnection, project_id: &str, task_id: &str, title: &str) -> Result<Result<(), String>> {
    let input = json!({ "featureTaskId": task_id, "title": format!("Design: {title}"), "context": null, "inTransaction": true });
    let outcome = request_design_ticket(reach, Some(tx), project_id, input).await?;
    Ok(outcome.map_err(|error| if error.is_empty() { "The design ticket could not be created.".into() } else { error }))
}

async fn answer(reach: &Reach<'_>, project_id: &str, note_id: &str, task_id: &str) -> Result<Value> {
    hint(reach, &[StreamHintKind::Board], Some(project_id)).await?;
    let note = project_notes::view_of(reach.db, project_id, note_id, false).await?;
    let task = project_tasks::get_project_task_view(reach.db, task_id).await?;
    Ok(json!({ "projectId": project_id, "noteId": note_id, "taskId": task_id, "note": note, "task": task }))
}

/// `projectNote.refineCreate`: one ticket from an approved proposal, linked
/// to the note, which is archived pointing at it.
async fn refine_create(reach: &Reach<'_>, payload: &ProjectNoteRefineCreate) -> Result<Result<Value, String>> {
    let (project_id, note_id) = (&payload.project_id, &payload.note_id);
    let title = js::trim(&payload.title).to_string();
    let objective = match refinement_objective(&title, &payload.outcome, &payload.boundaries, &payload.acceptance_criteria, payload.design_decision, &payload.design_reason) {
        Ok(objective) => objective,
        Err(error) => return Ok(Err(error)),
    };
    let status = wire(&payload.status).as_str().unwrap_or("backlog").to_string();
    let mut tx = reach.db.begin().await?;
    let Some(note) = sqlx::query("select status, archived_from, promoted_at from project_notes where id = $1 and project_id = $2 for update")
        .bind(note_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err("Unknown note".into()));
    };
    let state: String = note.try_get("status")?;
    if state == "dismissed" {
        return Ok(Err("This note was dismissed from the refinement session, so it cannot create a ticket.".into()));
    }
    let archived_from: Option<String> = note.try_get("archived_from")?;
    let promoted: Option<chrono::DateTime<chrono::Utc>> = note.try_get("promoted_at")?;
    let linked: Option<String> = sqlx::query_scalar("select id from project_note_tickets where note_id = $1 limit 1").bind(note_id).fetch_optional(&mut *tx).await?;
    if state == "archived" && (archived_from.is_some() || (promoted.is_none() && linked.is_none())) {
        return Ok(Err("This note is archived. Restore it before creating a ticket from it.".into()));
    }
    let spent: Option<String> =
        sqlx::query_scalar("select id from project_note_tickets where proposal_id = $1").bind(&payload.proposal_id).fetch_optional(&mut *tx).await?;
    if spent.is_some() {
        return Ok(Err("This proposal already created a ticket.".into()));
    }
    let task_id = new_id("ptask");
    sqlx::query("insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, needs_design) values ($1,$2,$3,$4,$5,$6,'feature',false)")
        .bind(&task_id)
        .bind(project_id)
        .bind(&title)
        .bind(&objective)
        .bind(&status)
        .bind(next_order(&mut *tx, &status).await?)
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into project_note_tickets(id, project_id, note_id, task_id, proposal_id) values ($1,$2,$3,$4,$5)")
        .bind(new_id("pnt"))
        .bind(project_id)
        .bind(note_id)
        .bind(&task_id)
        .bind(&payload.proposal_id)
        .execute(&mut *tx)
        .await?;
    if payload.design_decision == DesignDecision::Required {
        if let Err(error) = design_in(reach, &mut tx, project_id, &task_id, &title).await? {
            return Ok(Err(error));
        }
    }
    sqlx::query(
        "update project_notes
            set status = 'archived',
                promoted_task_id = coalesce(promoted_task_id, $3),
                promoted_at = coalesce(promoted_at, now()),
                archived_at = coalesce(archived_at, now()),
                archived_from = null,
                dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                revision = revision + 1, updated_at = now()
          where id = $1 and project_id = $2",
    )
    .bind(note_id)
    .bind(project_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Ok(answer(reach, project_id, note_id, &task_id).await?))
}

/// `projectNote.refineUpdate`: the ticket already linked to the note changes in place.
async fn refine_update(reach: &Reach<'_>, payload: &ProjectNoteRefineUpdate) -> Result<Result<Value, String>> {
    let (project_id, note_id, task_id) = (&payload.project_id, &payload.note_id, &payload.task_id);
    let title = js::trim(&payload.title).to_string();
    let objective = match refinement_objective(&title, &payload.outcome, &payload.boundaries, &payload.acceptance_criteria, payload.design_decision, &payload.design_reason) {
        Ok(objective) => objective,
        Err(error) => return Ok(Err(error)),
    };
    let mut tx = reach.db.begin().await?;
    let state: Option<String> = sqlx::query_scalar("select status from project_notes where id = $1 and project_id = $2 for update")
        .bind(note_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(state) = state else { return Ok(Err("Unknown note".into())) };
    if state == "dismissed" {
        return Ok(Err("This note was dismissed from the refinement session, so it cannot update a ticket.".into()));
    }
    let link: Option<String> = sqlx::query_scalar("select id from project_note_tickets where note_id = $1 and task_id = $2 and project_id = $3")
        .bind(note_id)
        .bind(task_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    if link.is_none() {
        return Ok(Err("This ticket is not linked to the note, so the proposal cannot update it.".into()));
    }
    let task: Option<String> =
        sqlx::query_scalar("select id from project_tasks where id = $1 and project_id = $2").bind(task_id).bind(project_id).fetch_optional(&mut *tx).await?;
    if task.is_none() {
        return Ok(Err("Unknown ticket".into()));
    }
    sqlx::query("update project_tasks set title = $3, objective = $4, updated_at = now() where id = $1 and project_id = $2")
        .bind(task_id)
        .bind(project_id)
        .bind(&title)
        .bind(&objective)
        .execute(&mut *tx)
        .await?;
    if payload.design_decision == DesignDecision::Required {
        if let Err(error) = design_in(reach, &mut tx, project_id, task_id, &title).await? {
            return Ok(Err(error));
        }
    }
    tx.commit().await?;
    Ok(Ok(answer(reach, project_id, note_id, task_id).await?))
}
