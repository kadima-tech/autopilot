//! The board commands that ask the project's workflow for a design ticket
//! (`design.requested`): `projectTask.create`, `projectTask.reenableDesign`,
//! `projectNote.refineCreate` and `refineUpdate`; and the two that may start
//! a ticket through the board's start (`board_start`): `projectTask.update`
//! and `projectTask.reorder`. Port of those cases of `CommandService` in
//! `apps/api/src/domain/commands.ts`.

use anyhow::Result;
use autopilot_contracts::applications::project_application;
use autopilot_contracts::commands::{CommandInput, ProjectNoteRefineCreate, ProjectNoteRefineUpdate, ProjectTaskCreate, ProjectTaskReorder, ProjectTaskUpdate};
use autopilot_contracts::domain::{MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE};
use autopilot_contracts::js;
use autopilot_contracts::planning::{refinement_ticket_objective, DesignDecision};
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, Row};

use crate::domain::board_start::{auto_start, Overrides};
use crate::domain::design_tickets::{clear_design_ticket, design_work_started, ensure_design_ticket, next_order, reenable_design_gate, request_design_ticket};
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
pub(crate) async fn create_project_task(reach: &Reach<'_>, payload: &ProjectTaskCreate) -> Result<Result<Value, String>> {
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
    let needs_design: Option<Option<bool>> =
        sqlx::query_scalar("select needs_design from project_tasks where id = $1 and project_id = $2").bind(task_id).bind(project_id).fetch_optional(&mut *tx).await?;
    let Some(needs_design) = needs_design else {
        return Ok(Err("Unknown ticket".into()));
    };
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
    } else if needs_design == Some(true) {
        // "Not required" clears Needs design and its gate, as `projectTask.update` does.
        if let Err(error) = clear_design_ticket(&mut tx, task_id).await? {
            return Ok(Err(error));
        }
    }
    tx.commit().await?;
    Ok(Ok(answer(reach, project_id, note_id, task_id).await?))
}

fn column_text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).filter(|value| !value.is_null()).and_then(|value| js::to_string(Some(value)))
}

/// `value?.trim() || null` for a payload field, else the stored column.
fn edited(value: &Option<String>, row: &Map<String, Value>, key: &str) -> Option<String> {
    match value {
        None => column_text(row, key),
        Some(text) => Some(js::trim(text).to_string()).filter(|text| !text.is_empty()),
    }
}

/// As [`edited`], for a field whose null clears it.
fn edited_nullable(value: &Option<Option<String>>, row: &Map<String, Value>, key: &str) -> Option<String> {
    match value {
        None => column_text(row, key),
        Some(value) => edited(&Some(value.clone().unwrap_or_default()), row, key),
    }
}

/// Insert `value` under `key` when it is present, as a TypeScript object literal leaves out `undefined`.
fn put(input: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        input.insert(key.into(), value);
    }
}

/// `projectTask.update`. A design ticket moved to In Progress from its editor starts its design loop.
/// A ticket moved to another column: signal it (`signal.ticket.moved`).
async fn ticket_moved(db: &sqlx::PgPool, task_id: &str, from: &str, to: &str, actor: &str) -> Result<()> {
    use crate::domain::signals::{record_now, Signal, SignalKind};
    let signal = Signal {
        kind: SignalKind::TicketMoved,
        project_id: None,
        workstream_id: None,
        task_id: Some(task_id.to_string()),
        payload: json!({ "from": from, "to": to }),
        actor_id: actor.to_string(),
    };
    record_now(db, &signal).await?;
    Ok(())
}

pub async fn update_project_task(reach: &Reach<'_>, payload: &ProjectTaskUpdate, actor: &str) -> Result<Result<Value, String>> {
    let db = reach.db;
    let Some(task) = sqlx::query("select * from project_tasks where id = $1").bind(&payload.task_id).fetch_optional(db).await? else {
        return Ok(Err("Unknown planning task".into()));
    };
    let row = crate::db::node_row(&task);
    let task_project = column_text(&row, "project_id").unwrap_or_default();
    let project_id = payload.project_id.clone().unwrap_or_else(|| task_project.clone());
    if project_id != task_project {
        let project: Option<String> = sqlx::query_scalar("select id from projects where id = $1").bind(&project_id).fetch_optional(db).await?;
        if project.is_none() {
            return Ok(Err("Unknown project".into()));
        }
        let origin: Option<i32> = sqlx::query_scalar(
            "select 1 from project_note_tickets where task_id = $1 union all select 1 from project_notes where promoted_task_id = $1 limit 1",
        )
        .bind(&payload.task_id)
        .fetch_optional(db)
        .await?;
        if origin.is_some() {
            return Ok(Err("A ticket promoted from a note must stay in the note's project.".into()));
        }
    }

    let previous_status = column_text(&row, "status").unwrap_or_default();
    let status = payload.status.as_ref().map(wire).and_then(|status| status.as_str().map(str::to_string)).unwrap_or_else(|| previous_status.clone());
    let sort_order = if status != previous_status { next_order(db, &status).await? } else { task.try_get::<Option<i32>, _>("sort_order")?.unwrap_or(0) };
    let external_source = edited(&payload.external_source, &row, "external_source");
    let external_id = edited(&payload.external_id, &row, "external_id");
    let external_identifier = edited(&payload.external_identifier, &row, "external_identifier");
    let external_number: Option<i32> = match payload.external_number {
        None => task.try_get("external_number")?,
        Some(number) => i32::try_from(number).ok(),
    };
    let external_url = edited(&payload.external_url, &row, "external_url");
    let assignee_id = edited_nullable(&payload.assignee_id, &row, "assignee_id");
    let assignee_name = edited_nullable(&payload.assignee_name, &row, "assignee_name");
    let assignee_email = edited_nullable(&payload.assignee_email, &row, "assignee_email");
    let application_id = match &payload.application_id {
        None if project_id == task_project => column_text(&row, "application_id"),
        None => None,
        Some(application) => application.clone(),
    };
    if let Some(Some(application)) = &payload.application_id {
        let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_optional(db).await?;
        if project_application(&crate::db::stored_json(&configuration.unwrap_or(Value::Null)), Some(application)).is_none() {
            return Ok(Err(format!("\"{application}\" is not one of this project's applications.")));
        }
    }

    let kind = column_text(&row, "kind").unwrap_or_else(|| "feature".into());
    let needs_design = row.get("needs_design") == Some(&Value::Bool(true));
    let next_needs_design = payload.needs_design.unwrap_or(needs_design);
    let intent = payload.design_intent.as_ref().map(wire);
    let mode = payload.design_mode.as_ref().map(wire);
    let pack = payload.design_pack_id.as_ref().map(|pack| pack.clone().map_or(Value::Null, Value::String));
    if kind == "design" {
        if project_id != task_project {
            return Ok(Err("A design stays in the project of its linked feature ticket.".into()));
        }
        let mut conn = db.acquire().await?;
        if design_work_started(&mut conn, &payload.task_id).await? {
            let changes_brief = payload.objective.as_ref().is_some_and(|objective| Some(objective) != column_text(&row, "objective").as_ref());
            let changes_workflow = [(&intent, "design_intent"), (&mode, "design_mode"), (&pack, "design_pack_id")]
                .iter()
                .any(|(value, column)| value.as_ref().is_some_and(|value| Some(value) != row.get(*column)));
            if changes_brief || changes_workflow {
                return Ok(Err("Design work has started. Give feedback in Design to create an iteration; the original brief and workflow are preserved.".into()));
            }
        }
        if payload.needs_design == Some(true) {
            return Ok(Err("A design ticket cannot itself need design.".into()));
        }
        if intent.is_some() || mode.is_some() || pack.is_some() || payload.objective.is_some() || payload.title.is_some() {
            let Some(feature_id) = column_text(&row, "design_for_task_id") else {
                return Ok(Err("This design ticket is not linked to a feature.".into()));
            };
            let mut input = Map::new();
            input.insert("featureTaskId".into(), json!(feature_id));
            put(&mut input, "title", payload.title.clone().map(Value::String));
            put(&mut input, "brief", payload.objective.clone().map(Value::String));
            put(&mut input, "intent", intent.clone());
            put(&mut input, "mode", mode.clone());
            put(&mut input, "packId", pack.clone());
            let ensured = ensure_design_ticket(&mut conn, &Value::Object(input), None).await?;
            if ensured["ok"] != Value::Bool(true) {
                return Ok(Err(js::to_string(ensured.get("error")).unwrap_or_default()));
            }
        }
    } else if next_needs_design || intent.is_some() || mode.is_some() || pack.is_some() || payload.design_context.is_some() {
        let mut input = Map::new();
        input.insert("featureTaskId".into(), json!(payload.task_id));
        let title = match &payload.title {
            None => column_text(&row, "title").unwrap_or_default(),
            Some(title) => format!("Design: {}", js::trim(title)),
        };
        input.insert("title".into(), json!(title));
        put(&mut input, "brief", payload.objective.clone().map(Value::String));
        put(&mut input, "intent", intent.clone());
        put(&mut input, "mode", mode.clone());
        put(&mut input, "packId", pack.clone());
        put(&mut input, "context", payload.design_context.as_ref().map(wire));
        if let Err(error) = request_design_ticket(reach, None, &task_project, Value::Object(input)).await? {
            return Ok(Err(error));
        }
    } else if needs_design && payload.needs_design == Some(false) {
        let mut conn = db.acquire().await?;
        if let Err(error) = clear_design_ticket(&mut conn, &payload.task_id).await? {
            return Ok(Err(error));
        }
    }

    let title = match &payload.title {
        None => column_text(&row, "title"),
        Some(title) => Some(js::trim(title).to_string()),
    };
    let objective = payload.objective.clone().or_else(|| column_text(&row, "objective"));
    let updated = sqlx::query(
        "update project_tasks
            set project_id = $2, title = $3, objective = $4, status = $5, sort_order = $6,
                external_source = $7, external_id = $8, external_url = $9,
                external_identifier = $10, external_number = $11,
                assignee_id = $12, assignee_name = $13, assignee_email = $14,
                needs_design = $15, application_id = $16, updated_at = now()
          where id = $1",
    )
    .bind(&payload.task_id)
    .bind(&project_id)
    .bind(title)
    .bind(objective)
    .bind(&status)
    .bind(sort_order)
    .bind(external_source)
    .bind(external_id)
    .bind(external_url)
    .bind(external_identifier)
    .bind(external_number)
    .bind(assignee_id)
    .bind(assignee_name)
    .bind(assignee_email)
    .bind(next_needs_design)
    .bind(application_id)
    .execute(db)
    .await;
    if let Err(err) = updated {
        return Ok(Err(err.to_string()));
    }
    if status != previous_status {
        ticket_moved(db, &payload.task_id, &previous_status, &status, actor).await?;
    }

    // Only a design ticket starts from its editor; an engineering worker starts from a drag or the Spawn composer.
    let trigger = wire(&payload.trigger).as_str().unwrap_or("board").to_string();
    let starts = !actor.starts_with("planning:") && trigger == "status_edit" && status == "in_progress" && previous_status != "in_progress" && kind == "design";
    let start = if starts { Some(auto_start(reach, &payload.task_id, actor, &trigger, Some(&previous_status), Overrides::default()).await?) } else { None };
    let mut result = Map::new();
    result.insert("taskId".into(), json!(payload.task_id));
    if let Some(start) = start {
        result.extend(start.fields());
    }
    if let Value::Object(card) = project_tasks::task_result(db, &payload.task_id, &project_id).await? {
        result.extend(card);
    }
    hint(reach, &[StreamHintKind::Board], None).await?;
    Ok(Ok(Value::Object(result)))
}

/// `projectTask.reorder`: a full destination column. A drop into In Progress
/// (or a drag within it, which retries a refused start) starts the ticket.
pub async fn reorder_project_task(reach: &Reach<'_>, payload: &ProjectTaskReorder, actor: &str) -> Result<Result<Value, String>> {
    let db = reach.db;
    let previous: Option<String> = sqlx::query_scalar("select status from project_tasks where id = $1").bind(&payload.task_id).fetch_optional(db).await?;
    let Some(previous) = previous else { return Ok(Err("Unknown planning task".into())) };
    if !payload.task_ids.contains(&payload.task_id) {
        return Ok(Err("The moved task must be part of the new order".into()));
    }
    let unique: std::collections::HashSet<&String> = payload.task_ids.iter().collect();
    if unique.len() != payload.task_ids.len() {
        return Ok(Err("The new order contains duplicate tasks".into()));
    }
    let status = wire(&payload.status).as_str().unwrap_or_default().to_string();
    let mut tx = db.begin().await?;
    let current: Vec<String> = sqlx::query_scalar("select id from project_tasks where status = $1 order by sort_order asc, created_at asc")
        .bind(&status)
        .fetch_all(&mut *tx)
        .await?;
    let ordered = project_tasks::merge_column_order(&current, &payload.task_ids, &payload.task_id);
    for (index, id) in ordered.iter().enumerate() {
        sqlx::query(
            "update project_tasks
                set status = $2, sort_order = $3,
                    updated_at = case when id = $4 then now() else updated_at end
              where id = $1 and (id = $4 or status = $2)",
        )
        .bind(id)
        .bind(&status)
        .bind(index as i32)
        .bind(&payload.task_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if status != previous {
        ticket_moved(db, &payload.task_id, &previous, &status, actor).await?;
    }

    let trigger = wire(&payload.trigger).as_str().unwrap_or("board").to_string();
    let starts = status == "in_progress" && (previous != "in_progress" || trigger == "drag");
    let start = if starts { Some(auto_start(reach, &payload.task_id, actor, &trigger, Some(&previous), Overrides::default()).await?) } else { None };
    let mut result = Map::new();
    result.insert("taskId".into(), json!(payload.task_id));
    result.insert("status".into(), json!(status));
    result.insert("taskIds".into(), json!(ordered));
    if let Some(start) = start {
        result.extend(start.fields());
    }
    hint(reach, &[StreamHintKind::Board], None).await?;
    Ok(Ok(Value::Object(result)))
}
