//! `/api/canvas/:projectId/…`: the design canvas's routes, served while the
//! canvas plugin is enabled. Writes are refused with the canvas's own
//! sentence; a stale pending change is a 409 so the app can offer a refresh.

use autopilot_contracts::canvas::{app_frames, handoff_blocked, proposal_key, proposal_spec, room_stamp, rounds_of, ticket_canvas_key, ticket_views, CanvasDoc, CanvasVersion, APPROVED_CLOSED};
use autopilot_contracts::canvas_design::design_tokens;
use autopilot_contracts::stream::StreamHintKind;
use axum::body::Bytes;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::{chat_engine, planning_actions, planning_projects};
use crate::http::{json_response, plugin_turned_off};
use crate::plugins::canvas::{live_backend, TicketRow, AGENT_TITLE, CANVAS_PLUGIN_ID, OPEN_TICKETS, TICKET_ROWS};
use crate::plugins::canvas_store::{CanvasStore, Decision, LinkChange, StoreError};
use crate::plugins::native::plugin_enabled;
use crate::state::AppState;

type Outcome = Result<Value, StoreError>;

fn failed(message: impl Into<String>) -> StoreError {
    StoreError::Failed(anyhow::anyhow!(message.into()))
}

fn refused(message: impl Into<String>) -> StoreError {
    StoreError::Refused(message.into())
}

fn respond(outcome: Outcome) -> Response {
    match outcome {
        Ok(body) => json_response(StatusCode::OK, &body),
        Err(error) => {
            let (status, message) = match &error {
                StoreError::Stale => (StatusCode::CONFLICT, error.to_string()),
                StoreError::Refused(message) => (StatusCode::BAD_REQUEST, message.clone()),
                StoreError::Invalid(issue) => (StatusCode::BAD_REQUEST, format!("The change is not valid: {}", issue.message)),
                StoreError::Failed(_) => {
                    let message = error.to_string();
                    let status = if message.to_lowercase().contains("not found") { StatusCode::NOT_FOUND } else { StatusCode::INTERNAL_SERVER_ERROR };
                    (status, message)
                }
            };
            json_response(status, &json!({ "ok": false, "error": message }))
        }
    }
}

/// A body field's refusal, worded as zod words it.
fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::Invalid(autopilot_contracts::canvas_design::Issue { path: Vec::new(), message: message.into() })
}

fn received(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// An optional string of at most `max` characters, trimmed when `trim`; `null` allowed when `nullable`.
fn text_field(body: &Value, key: &str, (min, max): (usize, usize), trim: bool, nullable: bool, required: bool) -> Result<Option<Option<String>>, StoreError> {
    match body.get(key) {
        None if required => Err(invalid("Invalid input: expected string, received undefined")),
        None => Ok(None),
        Some(Value::Null) if nullable => Ok(Some(None)),
        Some(Value::String(text)) => {
            let text = if trim { text.trim() } else { text.as_str() };
            let length = text.encode_utf16().count();
            if length < min {
                return Err(invalid(format!("Too small: expected string to have >={min} characters")));
            }
            if length > max {
                return Err(invalid(format!("Too big: expected string to have <={max} characters")));
            }
            Ok(Some(Some(text.to_string())))
        }
        Some(other) => Err(invalid(format!("Invalid input: expected string, received {}", received(other)))),
    }
}

fn title_field(body: &Value) -> Result<Option<String>, StoreError> {
    Ok(text_field(body, "title", (0, 200), false, false, false)?.flatten())
}

/// The request's JSON body; none is `{}`.
async fn body_of(request: Request) -> Result<Value, StoreError> {
    let bytes: Bytes = axum::body::to_bytes(request.into_body(), 25 * 1024 * 1024).await.map_err(|_| refused("The request body is too large."))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Null) => Ok(json!({})),
        Ok(body) => Ok(body),
        Err(_) => Err(refused("Body is not valid JSON")),
    }
}

async fn project(db: &PgPool, project_id: &str) -> Outcome {
    let row: Option<(String, String)> = sqlx::query_as("select id,name from projects where id=$1").bind(project_id).fetch_optional(db).await.map_err(|error| StoreError::Failed(error.into()))?;
    row.map(|(id, name)| json!({ "id": id, "name": name })).ok_or_else(|| failed("Project not found"))
}

async fn ticket(db: &PgPool, project_id: &str, ticket_id: &str) -> Result<TicketRow, StoreError> {
    let sql = format!("{TICKET_ROWS} where t.project_id=$1 and t.id=$2 and t.kind='design'");
    let row = sqlx::query(&sql).bind(project_id).bind(ticket_id).fetch_optional(db).await.map_err(|error| StoreError::Failed(error.into()))?;
    row.as_ref().map(TicketRow::from_row).ok_or_else(|| failed("Design ticket not found"))
}

/// Rooms as the app shows them: each with its stamp ("App", or the direction's letter).
fn stamped(doc: &CanvasDoc) -> Value {
    let mut value = serde_json::to_value(doc).unwrap_or(Value::Null);
    let rooms: Vec<Value> = doc
        .rooms
        .iter()
        .map(|room| {
            let mut entry = serde_json::to_value(room).unwrap_or(Value::Null);
            entry["stamp"] = json!(room_stamp(&doc.rooms, room));
            entry
        })
        .collect();
    value["rooms"] = Value::Array(rooms);
    value
}

/// A version as the app compares it: stamped, HTML and image bodies left out (the kind says what was there).
fn compact(version: CanvasVersion) -> Value {
    let frames = version.frames.into_iter().map(|frame| autopilot_contracts::canvas::CanvasFrame { html: String::new(), image: String::new(), ..frame }).collect();
    let doc = CanvasDoc { project_id: String::new(), revision: version.revision, rooms: version.rooms, frames, pending: None, updated_at: String::new() };
    let rooms = stamped(&doc)["rooms"].take();
    json!({ "revision": version.revision, "title": version.title, "author": version.author, "at": version.at, "rooms": rooms, "frames": serde_json::to_value(&doc.frames).unwrap_or(Value::Null) })
}

/// The design sub-agent conversation's title for a ticket.
fn ticket_agent_title(title: &str) -> String {
    autopilot_contracts::js::truncate(&format!("Design: {title}"), 160)
}

struct Canvas<'a> {
    db: &'a PgPool,
    store: CanvasStore<'a>,
}

impl Canvas<'_> {
    /// The project's design agent conversation. Only the canvas-kind
    /// conversation counts: one the agent once ran in under another kind (it
    /// began as a PM breakout) is not opened as the canvas chat.
    async fn links(&self, project_id: &str) -> Outcome {
        let id: Option<String> = sqlx::query_scalar("select id from planning_conversations where project_id=$1 and kind='canvas' and design_task_id is null")
            .bind(project_id)
            .fetch_optional(self.db)
            .await
            .map_err(|error| StoreError::Failed(error.into()))?;
        Ok(json!({ "conversationId": id }))
    }

    /// A design ticket as the view lists it, against the project's canvas.
    async fn ticket_of(&self, project_id: &str, row: &TicketRow, canvas: &CanvasDoc) -> Outcome {
        let key = ticket_canvas_key(project_id, &row.id);
        let link = self.store.link(&key).await?;
        let views = ticket_views(&app_frames(&canvas.rooms, &canvas.frames), link.as_ref(), &row.hints());
        let view = views.first();
        let rounds = if link.is_some() {
            let doc = self.store.read(&key).await?;
            rounds_of(&doc.rooms, &doc.frames)
        } else {
            Vec::new()
        };
        Ok(json!({
            "id": row.id,
            "title": row.title,
            "status": row.status,
            "feature": row.feature.clone().unwrap_or_default(),
            "view": view.map(|frame| &frame.id),
            "viewName": view.map_or("", |frame| frame.name.as_str()),
            "picked": link.is_some(),
            "rounds": rounds.len(),
            "proposals": rounds.iter().map(|round| round.proposals.len()).sum::<usize>(),
            "chosen": link.as_ref().and_then(|link| link.chosen.clone()),
            "approved": link.as_ref().and_then(|link| link.approved.clone()),
            "conversationId": row.conversation_id,
        }))
    }

    async fn tickets(&self, project_id: &str, canvas: &CanvasDoc) -> Outcome {
        let sql = format!("{TICKET_ROWS} where t.project_id=$1 and {OPEN_TICKETS} order by t.sort_order,t.id");
        let rows = sqlx::query(&sql).bind(project_id).fetch_all(self.db).await.map_err(|error| StoreError::Failed(error.into()))?;
        let mut listed = Vec::new();
        for row in &rows {
            listed.push(self.ticket_of(project_id, &TicketRow::from_row(row), canvas).await?);
        }
        Ok(Value::Array(listed))
    }

    /// The canvas agent's conversation for the project, or a design ticket's (`fresh` replaces it).
    async fn open(&self, project_id: &str, body: Value) -> Result<String, StoreError> {
        let opened = planning_projects::open_canvas(self.db, project_id, &body).await.map_err(|error| refused(format!("{error:#}")))?;
        opened["id"].as_str().filter(|id| !id.is_empty()).map(str::to_string).ok_or_else(|| refused("The agent's conversation could not be opened."))
    }
}

/// The canvas routes answer only while the plugin is enabled.
async fn serve<F>(state: AppState, request: Request, work: F) -> Response
where
    F: AsyncFnOnce(&Canvas<'_>, Value) -> Outcome,
{
    if !plugin_enabled(&state.db, CANVAS_PLUGIN_ID).await.unwrap_or(false) {
        return plugin_turned_off();
    }
    let reads_body = request.method() == axum::http::Method::POST;
    let body = if reads_body {
        match body_of(request).await {
            Ok(body) => body,
            Err(error) => return respond(Err(error)),
        }
    } else {
        Value::Null
    };
    let backend = live_backend(&state.db);
    let canvas = Canvas { db: &state.db, store: CanvasStore { backend: &backend } };
    respond(work(&canvas, body).await)
}

async fn read(State(state): State<AppState>, Path(project_id): Path<String>, request: Request) -> Response {
    serve(state, request, async |c, _| {
        project(c.db, &project_id).await?;
        let canvas = c.store.read(&project_id).await?;
        let preview = CanvasStore::preview(&canvas);
        Ok(json!({
            "canvas": stamped(&canvas),
            "preview": preview.as_ref().map(stamped),
            "history": c.store.history(&project_id).await?,
            "links": c.links(&project_id).await?,
            "tokens": design_tokens(),
            "tickets": c.tickets(&project_id, &canvas).await?,
        }))
    })
    .await
}

/// A design ticket's isolated canvas: its rounds of proposals, the ticket and its sub-agent's conversation.
async fn ticket_canvas(State(state): State<AppState>, Path((project_id, ticket_id)): Path<(String, String)>, request: Request) -> Response {
    serve(state, request, async |c, _| {
        project(c.db, &project_id).await?;
        let row = ticket(c.db, &project_id, &ticket_id).await?;
        let canvas = c.store.read(&project_id).await?;
        Ok(json!({
            "ticket": c.ticket_of(&project_id, &row, &canvas).await?,
            "canvas": stamped(&c.store.read(&ticket_canvas_key(&project_id, &ticket_id)).await?),
            "tokens": design_tokens(),
        }))
    })
    .await
}

/// Pick a design ticket up from the canvas, for a view of the app room when
/// one is given: it gets its isolated canvas and its design sub-agent's
/// conversation. Picking it up again keeps both and may change the view.
async fn pickup(State(state): State<AppState>, Path((project_id, ticket_id)): Path<(String, String)>, request: Request) -> Response {
    serve(state, request, async |c, body| {
        project(c.db, &project_id).await?;
        let row = ticket(c.db, &project_id, &ticket_id).await?;
        let view = text_field(&body, "view", (1, 64), true, true, false)?;
        if let Some(Some(view)) = &view {
            let canvas = c.store.read(&project_id).await?;
            if !app_frames(&canvas.rooms, &canvas.frames).iter().any(|frame| &frame.id == view) {
                return Err(refused("Pick the ticket up for a view in the app room."));
            }
        }
        let conversation_id = c.open(&project_id, json!({ "title": ticket_agent_title(&row.title), "designTaskId": ticket_id })).await?;
        let key = ticket_canvas_key(&project_id, &ticket_id);
        let before = c.store.link(&key).await?;
        c.store.set_link(&key, LinkChange { view, ..LinkChange::default() }).await?;
        Ok(json!({ "ok": true, "conversationId": conversation_id, "firstPickup": before.is_none() }))
    })
    .await
}

/// Reset a design ticket's proposals to zero so its design agent starts over
/// from the brief: a turn still running is stopped, the sub-agent gets a
/// fresh conversation, and the isolated canvas is emptied as a new version
/// with nothing chosen. The brief, the view and every other canvas are kept.
async fn reset(State(state): State<AppState>, Path((project_id, ticket_id)): Path<(String, String)>, request: Request) -> Response {
    let hub = state.hub.clone();
    serve(state, request, async |c, _| {
        project(c.db, &project_id).await?;
        let row = ticket(c.db, &project_id, &ticket_id).await?;
        let key = ticket_canvas_key(&project_id, &ticket_id);
        let Some(link) = c.store.link(&key).await? else { return Err(refused("Pick the ticket up before resetting its proposals.")) };
        if link.approved.is_some() {
            return Err(refused(APPROVED_CLOSED));
        }
        if let Some(conversation_id) = &row.conversation_id {
            let stopped = async {
                let surface = planning_actions::conversation(c.db, conversation_id).await?.surface();
                chat_engine::stop(&hub, surface, conversation_id).await
            };
            stopped.await.map_err(|error| refused(format!("{error:#}")))?;
        }
        let conversation_id = c.open(&project_id, json!({ "title": ticket_agent_title(&row.title), "designTaskId": ticket_id, "fresh": true })).await?;
        Ok(json!({ "ok": true, "conversationId": conversation_id, "canvas": stamped(&c.store.reset_ticket(&key).await?) }))
    })
    .await
}

/// The user's edits on a ticket's isolated canvas: the same operations, which never reach the app.
async fn ticket_ops(State(state): State<AppState>, Path((project_id, ticket_id)): Path<(String, String)>, request: Request) -> Response {
    serve(state, request, async |c, body| {
        ticket(c.db, &project_id, &ticket_id).await?;
        let key = ticket_canvas_key(&project_id, &ticket_id);
        if c.store.link(&key).await?.is_none() {
            return Err(refused("Pick the ticket up before editing its canvas."));
        }
        let title = title_field(&body)?;
        let outcome = c.store.apply(&key, body.get("ops").unwrap_or(&Value::Null), "user", title.as_deref(), false, true).await?;
        Ok(json!({ "ok": true, "canvas": outcome.canvas() }))
    })
    .await
}

/// Choose a proposal on a ticket's isolated canvas (or clear the choice); approving it is the next step.
async fn choose(State(state): State<AppState>, Path((project_id, ticket_id)): Path<(String, String)>, request: Request) -> Response {
    serve(state, request, async |c, body| {
        ticket(c.db, &project_id, &ticket_id).await?;
        let frame = text_field(&body, "frame", (1, 64), true, true, true)?.flatten();
        let key = ticket_canvas_key(&project_id, &ticket_id);
        let Some(link) = c.store.link(&key).await? else { return Err(refused("Pick the ticket up before choosing a proposal.")) };
        if link.approved.is_some() {
            return Err(refused(APPROVED_CLOSED));
        }
        if let Some(frame) = &frame {
            if !c.store.read(&key).await?.frames.iter().any(|candidate| proposal_key(candidate) == frame) {
                return Err(refused("That proposal is not on the ticket's canvas."));
            }
        }
        let link = c.store.set_link(&key, LinkChange { chosen: Some(frame), ..LinkChange::default() }).await?;
        Ok(json!({ "ok": true, "link": link }))
    })
    .await
}

/// Approve the chosen proposal and hand it to engineering. It is refused,
/// with what to change, when the project's workflow does not carry an
/// approved design from the Canvas node to engineering, or when the design
/// gate refuses it; nothing is written then and the user can approve again.
async fn approve(State(state): State<AppState>, Path((project_id, ticket_id)): Path<(String, String)>, request: Request) -> Response {
    let host = state.plugin_host.clone();
    serve(state, request, async |c, _| {
        project(c.db, &project_id).await?;
        let row = ticket(c.db, &project_id, &ticket_id).await?;
        let key = ticket_canvas_key(&project_id, &ticket_id);
        let Some(link) = c.store.link(&key).await? else { return Err(refused("Pick the ticket up before approving a proposal.")) };
        if link.approved.is_some() {
            return Err(refused(APPROVED_CLOSED));
        }
        let Some(chosen) = link.chosen else { return Err(refused("Choose a proposal before approving it.")) };
        let canvas = c.store.read(&key).await?;
        let rounds = rounds_of(&canvas.rooms, &canvas.frames);
        let found = rounds.iter().find_map(|round| round.proposals.iter().position(|unit| unit.key == chosen).map(|index| (round, index)));
        let Some((round, index)) = found else { return Err(refused("The chosen proposal is no longer on the ticket's canvas. Choose another one, then approve it.")) };
        let unit = &round.proposals[index];
        let configuration: Option<Value> =
            sqlx::query_scalar("select configuration from projects where id=$1").bind(&project_id).fetch_optional(c.db).await.map_err(|error| StoreError::Failed(error.into()))?.flatten();
        crate::plugins::refresh_harness_registry(c.db).await?;
        let workflow = autopilot_contracts::project_workflow::project_workflow(&configuration.map(|stored| crate::db::stored_json(&stored)).unwrap_or(Value::Null)).workflow;
        let nodes: Vec<(String, String, String)> = workflow.nodes.iter().map(|node| (node.id.clone(), node.plugin.clone(), node.title.clone())).collect();
        if let Some(blocked) = handoff_blocked(&nodes, CANVAS_PLUGIN_ID, |node| crate::domain::design_handoff::approved_design_reaches_engineering(&workflow, Some(node))) {
            return Err(refused(blocked));
        }
        let label = format!("P{} · r{}", index + 1, round.number);
        let name = unit.frames.iter().map(|frame| frame.name.as_str()).collect::<Vec<_>>().join(" + ");
        let spec = proposal_spec(&unit.frames, &row.title, &label);
        let note = format!("Approved {label} ({name}) on the design ticket's canvas.");
        crate::domain::design_stage::approve_design_proposal(c.db, &ticket_id, &spec, &note, "local-user").await?.map_err(refused)?;
        c.store.set_link(&key, LinkChange { approved: Some(Some(unit.key.clone())), ..LinkChange::default() }).await?;
        // The approval goes along the workflow from the Canvas node: the implementation ticket starts.
        let review_id: Option<String> = sqlx::query_scalar("select id from design_reviews where project_task_id = $1 order by updated_at desc limit 1")
            .bind(&ticket_id)
            .fetch_optional(c.db)
            .await
            .map_err(|error| StoreError::Failed(error.into()))?;
        if let Some(review_id) = review_id {
            crate::domain::design_handoff::announce_design_approved(&host.reach(), &review_id, crate::domain::design_handoff::ApprovedBy::Canvas).await;
        }
        let mut conn = c.db.acquire().await.map_err(|error| StoreError::Failed(error.into()))?;
        crate::stream::publish_hint(&mut conn, StreamHintKind::Board).await.map_err(|error| StoreError::Failed(error.into()))?;
        let project_canvas = c.store.read(&project_id).await?;
        Ok(json!({ "ok": true, "ticket": c.ticket_of(&project_id, &row, &project_canvas).await? }))
    })
    .await
}

async fn version(State(state): State<AppState>, Path((project_id, revision)): Path<(String, String)>, request: Request) -> Response {
    serve(state, request, async |c, _| {
        let found = match revision.parse::<i64>() {
            Ok(revision) => c.store.version(&project_id, revision).await?,
            Err(_) => None,
        };
        let version = found.ok_or_else(|| failed("Version not found"))?;
        Ok(json!({ "version": compact(version) }))
    })
    .await
}

async fn ops(State(state): State<AppState>, Path(project_id): Path<String>, request: Request) -> Response {
    serve(state, request, async |c, body| {
        project(c.db, &project_id).await?;
        let title = title_field(&body)?;
        let draft = match body.get("draft") {
            None => false,
            Some(Value::Bool(draft)) => *draft,
            Some(other) => return Err(invalid(format!("Invalid input: expected boolean, received {}", received(other)))),
        };
        let outcome = c.store.apply(&project_id, body.get("ops").unwrap_or(&Value::Null), "user", title.as_deref(), draft, false).await?;
        Ok(json!({ "ok": true, "canvas": outcome.canvas() }))
    })
    .await
}

async fn restore(State(state): State<AppState>, Path(project_id): Path<String>, request: Request) -> Response {
    serve(state, request, async |c, body| {
        let revision = match body.get("revision") {
            Some(value) if value.as_f64().is_some_and(|number| number.fract() == 0.0 && number >= 0.0) => value.as_f64().unwrap_or_default() as i64,
            Some(value) if value.is_number() => return Err(invalid("Too small: expected number to be >=0")),
            Some(other) => return Err(invalid(format!("Invalid input: expected number, received {}", received(other)))),
            None => return Err(invalid("Invalid input: expected number, received undefined")),
        };
        let title = title_field(&body)?;
        Ok(json!({ "ok": true, "canvas": c.store.restore(&project_id, revision, title.as_deref()).await? }))
    })
    .await
}

async fn pending(State(state): State<AppState>, Path((project_id, decision)): Path<(String, String)>, request: Request) -> Response {
    serve(state, request, async |c, _| {
        let decision = match decision.as_str() {
            "accept" => Decision::Accept,
            "dismiss" => Decision::Dismiss,
            "refresh" => Decision::Refresh,
            _ => return Err(invalid(r#"Invalid option: expected one of "accept"|"dismiss"|"refresh""#)),
        };
        Ok(json!({ "ok": true, "canvas": c.store.decide(&project_id, decision).await? }))
    })
    .await
}

/// The canvas's design agent: the project's canvas conversation, opened the
/// first time and reused after. Its messages go through the chat routes.
async fn agent(State(state): State<AppState>, Path(project_id): Path<String>, request: Request) -> Response {
    serve(state, request, async |c, _| {
        let found = project(c.db, &project_id).await?;
        let conversation_id = c.open(found["id"].as_str().unwrap_or_default(), json!({ "title": AGENT_TITLE })).await?;
        Ok(json!({ "ok": true, "conversationId": conversation_id }))
    })
    .await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/canvas/{project_id}", get(read))
        .route("/api/canvas/{project_id}/tickets/{ticket_id}", get(ticket_canvas))
        .route("/api/canvas/{project_id}/tickets/{ticket_id}/pickup", post(pickup))
        .route("/api/canvas/{project_id}/tickets/{ticket_id}/reset", post(reset))
        .route("/api/canvas/{project_id}/tickets/{ticket_id}/ops", post(ticket_ops))
        .route("/api/canvas/{project_id}/tickets/{ticket_id}/choose", post(choose))
        .route("/api/canvas/{project_id}/tickets/{ticket_id}/approve", post(approve))
        .route("/api/canvas/{project_id}/versions/{revision}", get(version))
        .route("/api/canvas/{project_id}/ops", post(ops))
        .route("/api/canvas/{project_id}/restore", post(restore))
        .route("/api/canvas/{project_id}/pending/{decision}", post(pending))
        .route("/api/canvas/{project_id}/agent", post(agent))
}
