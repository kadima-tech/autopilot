//! The Head of Product and the voice agent: `GET /api/supervisor`, the
//! operator's portfolio (port of the read in `apps/api/src/supervisor-routes.ts`);
//! sending to and stopping either chat (`POST /api/supervisor/messages`,
//! `…/stop`, `POST /api/voice/messages`, `…/stop`), which run here when this
//! server runs their turns (`AUTOPILOT_WORKER_HUB=rust` with
//! `AUTOPILOT_PLUGIN_HOST=rust`) and are forwarded otherwise, as is the
//! voice tool route (`POST /api/voice/tools/:key`); `GET /api/voice/turns`
//! always. Port of `supervisor-routes.ts` and `voice-routes.ts`.

use std::sync::Arc;

use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::supervisor::{SupervisorMessage, SUPERVISOR_ID};
use autopilot_contracts::voice::{VoiceMessage, VOICE_CHAT_ID};
use axum::body::to_bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::chat::ChatError;
use crate::domain::chat_engine::{self, Outgoing};
use crate::domain::worker_hub::WorkerHub;
use crate::domain::{supervisor, voice, voice_tools};
use crate::http::{json_response, ok, ApiError, ApiResult, BODY_LIMIT};
use crate::proxy;
use crate::state::AppState;

async fn overview(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&supervisor::overview(&state.db).await?))
}

/// The hub when this server runs the supervisor chats' turns.
fn owner(state: &AppState) -> Option<Arc<WorkerHub>> {
    state.hub.clone().filter(|hub| chat_engine::owns_supervisor(Some(hub)))
}

/// `sendDeliveryFailure`: a refusal keeps its status. An unexpected failure
/// may come after a PM accepted the instruction, so it is a 500 that asks
/// for a retry with the same key, never a 4xx that would release it.
fn delivery_failure(err: &anyhow::Error) -> Response {
    match err.downcast_ref::<ChatError>() {
        Some(refusal) => json_response(refusal.status, &json!({ "error": refusal.message })),
        None => {
            eprintln!("[server] supervisor delivery failed: {err:#}");
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": "Delivery could not be confirmed. Retry the original message with its original destination." }),
            )
        }
    }
}

/// The body as `req.body` read it: `null` when there is none.
async fn body_of(request: Request) -> Result<Value, Box<Response>> {
    let bytes = to_bytes(request.into_body(), BODY_LIMIT).await.map_err(|err| Box::new(crate::http::error(StatusCode::PAYLOAD_TOO_LARGE, &err.to_string())))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|err| Box::new(crate::http::error(StatusCode::BAD_REQUEST, &format!("Body is not valid JSON: {err}"))))
}

fn invalid(message: &str) -> anyhow::Error {
    anyhow::Error::new(ChatError::new(StatusCode::BAD_REQUEST, message))
}

/// The answer to a send: the result, or the delivery failure.
fn answered(sent: anyhow::Result<Value>) -> Response {
    match sent {
        Ok(result) => ok(&result),
        Err(err) => delivery_failure(&err),
    }
}

async fn send_to_head_of_product(hub: &WorkerHub, body: &Value) -> anyhow::Result<Value> {
    let message: SupervisorMessage = autopilot_contracts::parse(body).map_err(|err| invalid(err.message()))?;
    let outgoing = Outgoing {
        text: message.text,
        request_key: Some(message.request_key),
        supervisor_target: message.project_id.map(|project| (project, message.source_seq)),
        ..Outgoing::default()
    };
    chat_engine::send_message(hub, ChatSurface::Supervisor, SUPERVISOR_ID, outgoing).await
}

async fn send_to_voice(hub: &WorkerHub, body: &Value) -> anyhow::Result<Value> {
    let message: VoiceMessage = autopilot_contracts::parse(body).map_err(|err| invalid(err.message()))?;
    let mut said = json!({ "origin": message.origin.map_or("user", |origin| origin.as_str()) });
    if let Some(about) = &message.about {
        said["about"] = voice::resolve_voice_target(hub.db(), &serde_json::to_value(about)?).await?;
    }
    if let Some(view) = &message.view {
        said["view"] = serde_json::to_value(view)?;
    }
    let outgoing = Outgoing { text: message.text, request_key: Some(message.request_key), voice: Some(said), ..Outgoing::default() };
    chat_engine::send_message(hub, ChatSurface::Supervisor, VOICE_CHAT_ID, outgoing).await
}

/// `POST /api/supervisor/messages`: a message for the Head of Product, or a
/// reply routed to one project's PM.
async fn supervise(State(state): State<AppState>, request: Request) -> Response {
    let Some(hub) = owner(&state) else { return proxy::forward(State(state), request).await };
    match body_of(request).await {
        Ok(body) => answered(send_to_head_of_product(&hub, &body).await),
        Err(response) => *response,
    }
}

/// `POST /api/voice/messages`: a spoken command, or a notice the app raises about an item.
async fn speak(State(state): State<AppState>, request: Request) -> Response {
    let Some(hub) = owner(&state) else { return proxy::forward(State(state), request).await };
    match body_of(request).await {
        Ok(body) => answered(send_to_voice(&hub, &body).await),
        Err(response) => *response,
    }
}

async fn stop(state: AppState, request: Request, id: &str) -> Response {
    let Some(hub) = owner(&state) else { return proxy::forward(State(state), request).await };
    match chat_engine::stop(&hub, ChatSurface::Supervisor, id).await {
        Ok(result) => ok(&result),
        Err(err) => ApiError::from(err).into_response(),
    }
}

async fn stop_supervisor(State(state): State<AppState>, request: Request) -> Response {
    stop(state, request, SUPERVISOR_ID).await
}

async fn stop_voice(State(state): State<AppState>, request: Request) -> Response {
    stop(state, request, VOICE_CHAT_ID).await
}

/// `POST /api/voice/tools/:key`, authorised by a running voice or Head of
/// Product turn's token alone: a chat refusal keeps its status, a failure
/// naming a token is a 401, anything else a 400.
async fn voice_tool(State(state): State<AppState>, Path(key): Path<String>, request: Request) -> Response {
    let Some(hub) = owner(&state) else { return proxy::forward(State(state), request).await };
    let auth = request.headers().get(axum::http::header::AUTHORIZATION).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
    let token = auth.strip_prefix("Bearer ").map(|token| autopilot_contracts::js::trim(token).to_string()).unwrap_or_default();
    let body = match body_of(request).await {
        Ok(body) => body,
        Err(response) => return *response,
    };
    match voice_tools::tool(&hub, &token, &key, &body).await {
        Ok(result) => ok(&result),
        Err(err) => {
            let error = err.to_string();
            let status = match err.downcast_ref::<ChatError>() {
                Some(refusal) => refusal.status,
                None if error.to_lowercase().contains("token") => StatusCode::UNAUTHORIZED,
                None => StatusCode::BAD_REQUEST,
            };
            json_response(status, &json!({ "ok": false, "error": error }))
        }
    }
}

/// `GET /api/voice/turns`: how the newest voice messages were routed.
async fn voice_turns(State(state): State<AppState>, Query(query): Query<std::collections::HashMap<String, String>>) -> ApiResult {
    Ok(ok(&voice_tools::turns(&state.db, query.get("limit").map(String::as_str)).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/supervisor", get(overview))
        .route("/api/supervisor/messages", post(supervise))
        .route("/api/supervisor/stop", post(stop_supervisor))
        .route("/api/voice/messages", post(speak))
        .route("/api/voice/stop", post(stop_voice))
        .route("/api/voice/tools/{key}", post(voice_tool))
        .route("/api/voice/turns", get(voice_turns))
}
