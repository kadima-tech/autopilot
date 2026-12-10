use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use serde_json::Value;

use crate::domain::{board_start, commands, hosted_commands};
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::http::{json_response, ok, ApiResult, JsonBody};
use crate::state::AppState;

const IDEMPOTENCY_HEADER: &str = "x-idempotency-key";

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
    let reach = hosted_commands::Reach { db: &state.db, data_dir: &state.config.data_dir, host: &state.plugin_host, hub: Some(&state.hub) };
    let result = board_start::run_command(&reach, kind, payload, SETTINGS_ACTOR).await?;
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

/// A body without a type is the unknown command `undefined`.
async fn command(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    let kind = match body.get("type") {
        Some(Value::String(kind)) => kind.clone(),
        Some(other) => autopilot_contracts::js::to_string(Some(other)).unwrap_or_else(|| "undefined".into()),
        None => "undefined".into(),
    };
    let key = headers
        .get(IDEMPOTENCY_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    run(&state, key, &kind, body.get("payload")).await.unwrap_or_else(axum::response::IntoResponse::into_response)
}

pub async fn run_unkeyed(state: &AppState, kind: &str, payload: &Value) -> ApiResult {
    run(state, None, kind, if payload.is_null() { None } else { Some(payload) }).await
}

pub async fn save_settings(state: &AppState, body: &Value) -> ApiResult {
    run_unkeyed(state, "app.settings.update", body).await
}

async fn unarchive(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let result = commands::unarchive_workstream(&state.db, &id, SETTINGS_ACTOR).await?;
    Ok(if result["ok"] == Value::Bool(true) { ok(&result) } else { json_response(StatusCode::BAD_REQUEST, &result) })
}

async fn archive(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    run_unkeyed(&state, "workstream.archive", &serde_json::json!({ "workstreamId": id })).await.unwrap_or_else(axum::response::IntoResponse::into_response)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/commands", post(command))
        .route("/api/workstreams/{id}/unarchive", post(unarchive))
        .route("/api/workstreams/{id}/archive", post(archive))
}
