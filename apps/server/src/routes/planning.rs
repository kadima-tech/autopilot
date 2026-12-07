//! The planning routes: `GET /api/planning/conversations/:id` (one
//! conversation's read model, `domain/planning.rs`), the PM's tools (`POST
//! /api/planning/tools`), applying and dismissing actions, deciding a
//! refinement session, opening and returning breakouts and sessions, and the
//! `messages` and `stop` aliases of `chat.send` and `chat.stop`, and a
//! project's planning (`domain/planning_projects.rs`: what Planning opens on,
//! a new PM thread, the canvas agent's conversation, the settings). Port of
//! `apps/api/src/planning-routes.ts`.

use std::collections::HashMap;

use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::commands::ImageAttachmentInput;
use autopilot_contracts::domain::ChatDeliveryMode;
use autopilot_contracts::js;
use axum::body::to_bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::Router;
use serde_json::{json, Map, Value};

use crate::domain::attachments::ImageInput;
use crate::domain::chat::ChatError;
use crate::domain::chat_engine::{self, Outgoing};
use crate::domain::planning_actions::{self, Planning};
use crate::domain::planning_turns::{self, MessageInput};
use crate::domain::tool_input::{self, Fields};
use crate::domain::{planning, planning_projects, planning_refinement, planning_tools};
use crate::http::{json_response, ok, ApiError, ApiResult, BODY_LIMIT};
use crate::state::AppState;

/// `z.coerce.number().int().positive()` over `?before=`, failing with the
/// message a thrown `ZodError` carries (its issues as indented JSON).
fn before(text: &str) -> Result<i64, String> {
    let trimmed = autopilot_contracts::js::trim(text);
    let number = if trimmed.is_empty() { 0.0 } else { trimmed.parse::<f64>().unwrap_or(f64::NAN) };
    let issue = if number.is_nan() {
        r#"{
    "expected": "number",
    "code": "invalid_type",
    "received": "NaN",
    "path": [],
    "message": "Invalid input: expected number, received NaN"
  }"#
    } else if number.fract() != 0.0 || !number.is_finite() {
        r#"{
    "expected": "int",
    "format": "safeint",
    "code": "invalid_type",
    "path": [],
    "message": "Invalid input: expected int, received number"
  }"#
    } else if number <= 0.0 {
        r#"{
    "origin": "number",
    "code": "too_small",
    "minimum": 0,
    "inclusive": false,
    "path": [],
    "message": "Too small: expected number to be >0"
  }"#
    } else {
        return Ok(number as i64);
    };
    Err(format!("[\n  {issue}\n]"))
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let before = match query.get("before").filter(|text| !text.is_empty()) {
        Some(text) => Some(before(text).map_err(ApiError::bad_request)?),
        None => None,
    };
    match planning::detail(&state.db, &id, before).await? {
        Some(detail) => Ok(ok(&detail)),
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "Conversation not found")),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/projects/{id}/planning", get(project_planning).post(create_conversation))
        .route("/api/projects/{id}/planning/canvas", post(open_canvas))
        .route("/api/projects/{id}/planning/settings", put(save_settings))
        .route("/api/planning/conversations/{id}", get(detail))
        .route("/api/planning/tools", post(tools))
        .route("/api/planning/conversations/{id}/breakouts", post(open_breakout))
        .route("/api/planning/conversations/{id}/refinements", post(start_refinement))
        .route("/api/planning/conversations/{id}/refinements/{session}/open", post(open_refinement))
        .route("/api/planning/conversations/{id}/refinements/{session}/decisions", post(decide_refinement))
        .route("/api/planning/breakouts/{id}/return", post(return_breakout))
        .route("/api/planning/conversations/{id}/messages", post(send))
        .route("/api/planning/conversations/{id}/stop", post(stop))
        .route("/api/planning/conversations/{id}/actions/{action}", post(decide_action))
}

/* The routes that apply actions, open breakouts and sessions, and the PM's
tools. */

/// `respond`: a chat refusal keeps its status; any other failure is a 404
/// when it says something was not found, a 401 when it names a token, else a 400.
fn failure(err: anyhow::Error) -> Response {
    let status = match err.downcast_ref::<ChatError>() {
        Some(chat) if chat.status != StatusCode::BAD_REQUEST => chat.status,
        _ => {
            let message = err.to_string().to_lowercase();
            if message.contains("not found") {
                StatusCode::NOT_FOUND
            } else if message.contains("token") {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_REQUEST
            }
        }
    };
    json_response(status, &json!({ "ok": false, "error": err.to_string() }))
}

fn answer(outcome: anyhow::Result<Value>) -> Response {
    match outcome {
        Ok(value) => ok(&value),
        Err(err) => failure(err),
    }
}

fn with_ok(value: Value) -> Value {
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    if let Value::Object(fields) = value {
        out.extend(fields);
    }
    Value::Object(out)
}

/// Run `handle` over the request's JSON body.
async fn planned<F>(state: AppState, request: Request, handle: F) -> Response
where
    F: AsyncFnOnce(&Planning<'_>, Value, &axum::http::HeaderMap) -> anyhow::Result<Value>,
{
    let hub = state.hub.clone();
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(err) => return crate::http::error(StatusCode::PAYLOAD_TOO_LARGE, &format!("could not read the request: {err}")),
    };
    let body: Value = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
    let planning = match Planning::new(&hub) {
        Ok(planning) => planning,
        Err(err) => return failure(err),
    };
    answer(handle(&planning, body, &parts.headers).await)
}

async fn tools(State(state): State<AppState>, request: Request) -> Response {
    planned(state, request, async |p, body, headers| {
        let auth = headers.get(axum::http::header::AUTHORIZATION).and_then(|value| value.to_str().ok()).unwrap_or_default();
        let token = auth.strip_prefix("Bearer ").map(js::trim).unwrap_or_default();
        planning_tools::tool(p, token, &body).await
    })
    .await
}

async fn project_planning(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    answer(planning_projects::overview(&state.db, &id).await)
}

async fn create_conversation(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, body, _| Ok(json!({ "ok": true, "conversation": planning_projects::create(p.db(), &id, &body).await? }))).await
}

async fn open_canvas(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, body, _| Ok(json!({ "ok": true, "conversation": planning_projects::open_canvas(p.db(), &id, &body).await? }))).await
}

async fn save_settings(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, body, _| {
        let settings = planning_projects::save_settings(p.db(), &id, (!body.is_null()).then_some(&body)).await?;
        Ok(json!({ "ok": true, "settings": settings }))
    })
    .await
}

async fn open_breakout(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, body, _| Ok(json!({ "ok": true, "breakout": planning_refinement::open_breakout(p, &id, &body).await? }))).await
}

async fn start_refinement(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, body, _| Ok(with_ok(planning_refinement::start_refinement_session(p, &id, &body).await?))).await
}

async fn open_refinement(State(state): State<AppState>, Path((id, session)): Path<(String, String)>, request: Request) -> Response {
    planned(state, request, async |p, _, _| Ok(with_ok(planning_refinement::open_refinement_session(p, &id, &session).await?))).await
}

async fn return_breakout(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, body, _| Ok(json!({ "ok": true, "breakout": planning_refinement::return_breakout(p, &id, &body).await? }))).await
}

async fn chat_ref(p: &Planning<'_>, id: &str) -> anyhow::Result<ChatSurface> {
    Ok(planning_actions::conversation(p.db(), id).await?.surface())
}

/// `POST /api/planning/conversations/:id/messages`: `chat.send` for a PM or breakout conversation.
async fn send(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, body, _| {
        let mut fields = Fields::new(Some(&body));
        let text = fields.text_or("text", true, 0, usize::MAX, "");
        let attachments: Vec<Value> = match fields.raw("attachments") {
            None => Vec::new(),
            Some(Value::Array(items)) => {
                for (index, item) in items.iter().enumerate() {
                    if let Err(err) = autopilot_contracts::parse::<ImageAttachmentInput>(item) {
                        fields.nested(&format!("attachments.{index}"), &err.issues);
                    }
                }
                items.clone()
            }
            Some(_) => {
                fields.issues.push(json!({ "expected": "array", "code": "invalid_type", "path": ["attachments"], "message": "Invalid input: expected array" }));
                Vec::new()
            }
        };
        let request_id = fields.text("requestId", false, 0, usize::MAX, false);
        let adapter = fields.text("adapter", false, 0, usize::MAX, true);
        let model = fields.text("model", false, 0, usize::MAX, true);
        let profile_id = fields.text("profileId", false, 0, usize::MAX, true);
        let mode = match fields.raw("mode").and_then(Value::as_str) {
            Some("steer") => Some(ChatDeliveryMode::Steer),
            Some("queue") => Some(ChatDeliveryMode::Queue),
            _ => None,
        };
        fields.finish()?;
        let images = attachments
            .iter()
            .map(|item| ImageInput {
                name: js::to_string(item.get("name")).unwrap_or_default(),
                mime_type: js::to_string(item.get("mimeType")).unwrap_or_default(),
                data: js::to_string(item.get("data")).unwrap_or_default(),
            })
            .collect();
        let mut message = MessageInput { text, attachments: images, request_id: request_id.unwrap_or_default(), adapter, model, profile_id };
        planning_turns::validate_message(&mut message)?;
        let surface = chat_ref(p, &id).await?;
        let outgoing = Outgoing {
            text: message.text,
            attachments,
            interrupt: false,
            mode,
            adapter: message.adapter,
            model: message.model,
            profile_id: message.profile_id,
            request_key: Some(message.request_id),
            actor_id: "local-user".into(),
            ..Default::default()
        };
        let mut sent = chat_engine::send_message(p.hub, surface, &id, outgoing).await?;
        if let Some(fields) = sent.as_object_mut() {
            fields.remove("duplicate");
        }
        Ok(with_ok(sent))
    })
    .await
}

/// `POST /api/planning/conversations/:id/stop`: `chat.stop`.
async fn stop(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    planned(state, request, async |p, _, _| {
        let surface = chat_ref(p, &id).await?;
        chat_engine::stop(p.hub, surface, &id).await?;
        Ok(json!({ "ok": true }))
    })
    .await
}

/// The conversation's detail, as the decision routes check their target against it.
async fn checked_detail(p: &Planning<'_>, id: &str) -> anyhow::Result<Value> {
    planning::detail(p.db(), id, None).await?.ok_or_else(|| planning_actions::thrown("Conversation not found"))
}

fn listed(detail: &Value, list: &str, id: &str) -> bool {
    detail[list].as_array().is_some_and(|items| items.iter().any(|item| item["id"] == id))
}

fn decision<'a>(body: &Value, options: &[&'a str]) -> anyhow::Result<&'a str> {
    let given = body.get("decision").and_then(Value::as_str);
    match options.iter().find(|option| Some(**option) == given) {
        Some(option) => Ok(option),
        None => {
            let quoted: Vec<String> = options.iter().map(|option| format!("\"{option}\"")).collect();
            Err(tool_input::zod_error(vec![json!({
                "code": "invalid_value",
                "values": options,
                "path": ["decision"],
                "message": format!("Invalid option: expected one of {}", quoted.join("|")),
            })]))
        }
    }
}

async fn decide_action(State(state): State<AppState>, Path((id, action)): Path<(String, String)>, request: Request) -> Response {
    planned(state, request, async |p, body, _| {
        let detail = checked_detail(p, &id).await?;
        if !listed(&detail, "actions", &action) {
            return Err(planning_actions::thrown("Action not found in this conversation"));
        }
        match decision(&body, &["apply", "dismiss"])? {
            "apply" => planning_actions::apply_action(p, &action).await,
            _ => planning_actions::dismiss(p, &action).await,
        }
    })
    .await
}

async fn decide_refinement(State(state): State<AppState>, Path((id, session)): Path<(String, String)>, request: Request) -> Response {
    planned(state, request, async |p, body, _| {
        let apply = decision(&body, &["apply", "dismiss"])? == "apply";
        let ids: Option<Vec<String>> = match body.get("actionIds") {
            None => None,
            Some(Value::Array(items)) if !items.is_empty() && items.iter().all(|item| item.as_str().is_some_and(|id| !id.is_empty())) => {
                Some(items.iter().filter_map(Value::as_str).map(str::to_string).collect())
            }
            Some(_) => {
                return Err(tool_input::zod_error(vec![json!({ "origin": "array", "code": "too_small", "minimum": 1, "inclusive": true, "path": ["actionIds"], "message": "Too small: expected array to have >=1 items" })]))
            }
        };
        let detail = checked_detail(p, &id).await?;
        if !listed(&detail, "refinements", &session) {
            return Err(planning_actions::thrown("Refinement session not found in this conversation"));
        }
        planning_refinement::decide_refinement(p, &id, &session, apply, ids.as_deref()).await
    })
    .await
}
