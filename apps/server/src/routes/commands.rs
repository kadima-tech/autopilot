//! `POST /api/commands`: every write a client sends. Port of the route in
//! `apps/api/src/routes.ts`.
//!
//! The command types this server runs (`domain::commands::PORTED`) are
//! parsed, run and recorded for idempotency here. Every other request,
//! including one this server cannot read, is forwarded to the TypeScript API
//! byte for byte, and it handles that request's idempotency key itself.

use axum::body::{to_bytes, Body};
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use serde_json::Value;

use autopilot_contracts::commands::parse_command;

use crate::domain::{commands, conductor, environments, hosted_commands, runtime_commands, workstream_lifecycle};
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::http::{json_response, ok, ApiResult, BODY_LIMIT};
use crate::proxy;
use crate::state::AppState;

const IDEMPOTENCY_HEADER: &str = "x-idempotency-key";

/// Parse, run and answer one ported command, as the TypeScript route does:
/// a stored answer for a key seen before, a 400 for invalid input or a
/// refusal, and the answer recorded under its key when the command succeeded.
async fn run(state: &AppState, key: Option<String>, kind: &str, payload: Option<&Value>) -> ApiResult {
    if let Some(key) = &key {
        let stored: Option<Value> = sqlx::query_scalar("select response from command_log where idempotency_key = $1")
            .bind(key)
            .fetch_optional(&state.db)
            .await?;
        if let Some(stored) = stored {
            return Ok(ok(&stored));
        }
    }
    // Some payload schemas (a credential's kind) are read from the harnesses in effect.
    crate::plugins::refresh_harness_registry(&state.db).await?;
    let command = match parse_command(kind, payload) {
        Ok(command) => command,
        Err(err) => return Ok(json_response(StatusCode::BAD_REQUEST, &commands::refused(err.message()))),
    };
    let result = match &state.plugin_host {
        _ if crate::domain::chat_engine::takes(state.hub.as_deref(), kind, payload) => {
            crate::domain::chat_engine::execute(state.hub.as_deref().expect("taken only with a hub"), &command, SETTINGS_ACTOR).await?
        }
        Some(host) if crate::plugin_host::COMMANDS.contains(&kind) => host.execute(&command).await?,
        Some(host) if environments::COMMANDS.contains(&kind) => environments::execute(&state.db, host, &command, payload, SETTINGS_ACTOR).await?,
        Some(host) if owns_lifecycle(state) && workstream_lifecycle::COMMANDS.contains(&kind) => {
            let reach = hosted_commands::Reach { db: &state.db, data_dir: &state.config.data_dir, host, hub: state.hub.as_deref() };
            workstream_lifecycle::execute(&reach, &command, SETTINGS_ACTOR).await?
        }
        Some(host) if hosted_commands::runs_here(kind, payload, state.hub.as_deref()) => {
            let reach = hosted_commands::Reach { db: &state.db, data_dir: &state.config.data_dir, host, hub: state.hub.as_deref() };
            hosted_commands::execute(&reach, &command, SETTINGS_ACTOR).await?
        }
        _ if conductor::COMMANDS.contains(&kind) => conductor::execute(&state.db, &state.config.data_dir, &command).await?,
        _ if runtime_commands::COMMANDS.contains(&kind) => match state.hub.as_deref() {
            Some(hub) => runtime_commands::execute(hub, &command).await,
            None => commands::refused("This control plane does not hold the workers' connections"),
        },
        _ => commands::execute(&state.db, &command, SETTINGS_ACTOR).await?,
    };
    crate::domain::discovery_requests::after_command(state.hub.as_deref(), kind, &result).await;
    let succeeded = result["ok"] == Value::Bool(true);
    if succeeded && commands::pushes_vault(kind) {
        state.push_vault().await;
    }
    if let (Some(key), true) = (&key, succeeded) {
        sqlx::query(
            "insert into command_log (idempotency_key, command, response) values ($1,$2,$3::jsonb)
             on conflict (idempotency_key) do nothing",
        )
        .bind(key)
        .bind(kind)
        .bind(&result)
        .execute(&state.db)
        .await?;
    }
    Ok(if succeeded { ok(&result) } else { json_response(StatusCode::BAD_REQUEST, &result) })
}

/// Whether this server owns the workstream run lifecycle: it holds the sockets and runs the plugins.
fn owns_lifecycle(state: &AppState) -> bool {
    state.hub.as_ref().is_some_and(|hub| hub.run_context().is_some())
}

async fn command(State(state): State<AppState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(err) => return crate::http::error(StatusCode::PAYLOAD_TOO_LARGE, &format!("could not read the command: {err}")),
    };
    let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
    let kind = parsed.as_ref().and_then(|body| body.get("type")).and_then(Value::as_str);
    let payload = parsed.as_ref().and_then(|body| body.get("payload"));
    let hosted = |kind: &str| {
        state.plugin_host.is_some()
            && (crate::plugin_host::COMMANDS.contains(&kind)
                || environments::COMMANDS.contains(&kind)
                || hosted_commands::runs_here(kind, payload, state.hub.as_deref())
                || owns_lifecycle(&state) && workstream_lifecycle::COMMANDS.contains(&kind))
    };
    let engine = |kind: &str| crate::domain::chat_engine::takes(state.hub.as_deref(), kind, payload);
    let machine = |kind: &str| state.hub.is_some() && runtime_commands::COMMANDS.contains(&kind);
    match kind.filter(|kind| commands::runs_here(kind, payload) || conductor::COMMANDS.contains(kind) || hosted(kind) || engine(kind) || machine(kind)) {
        Some(kind) => {
            let key = parts
                .headers
                .get(IDEMPOTENCY_HEADER)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            run(&state, key, kind, payload).await.unwrap_or_else(axum::response::IntoResponse::into_response)
        }
        None => proxy::forward(State(state), Request::from_parts(parts, Body::from(bytes))).await,
    }
}

/// A route that runs one command with a payload of its own, without idempotency.
pub async fn run_unkeyed(state: &AppState, kind: &str, payload: &Value) -> ApiResult {
    run(state, None, kind, if payload.is_null() { None } else { Some(payload) }).await
}

/// `PUT`/`POST /api/settings`: the `app.settings.update` command with the body as its payload.
pub async fn save_settings(state: &AppState, body: &Value) -> ApiResult {
    run_unkeyed(state, "app.settings.update", body).await
}

/// `POST /api/workstreams/:id/unarchive`: the `workstream.unarchive` command, without idempotency.
async fn unarchive(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let result = commands::unarchive_workstream(&state.db, &id, SETTINGS_ACTOR).await?;
    Ok(if result["ok"] == Value::Bool(true) { ok(&result) } else { json_response(StatusCode::BAD_REQUEST, &result) })
}

/// `POST /api/workstreams/:id/archive`: the `workstream.archive` command, without idempotency; forwarded unless this server owns the run lifecycle.
async fn archive(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    if !owns_lifecycle(&state) || state.plugin_host.is_none() {
        return proxy::forward(State(state), request).await;
    }
    run_unkeyed(&state, "workstream.archive", &serde_json::json!({ "workstreamId": id })).await.unwrap_or_else(axum::response::IntoResponse::into_response)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/commands", post(command))
        .route("/api/workstreams/{id}/unarchive", post(unarchive))
        .route("/api/workstreams/{id}/archive", post(archive))
}
