//! Settings › Access: investigation targets, rules and each project's mode.
//! A refusal answers 400 with `{ error }`, as the TypeScript routes did. The
//! watching bar (`…/investigations/watches`) is answered here when this
//! server holds the workers' sockets (a watch lives in the connection to the
//! worker that runs it) and forwarded to the TypeScript hub otherwise.

use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::investigate::Investigate;
use crate::domain::investigations::{self, Outcome};
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::http::{json_response, ok, ApiError, ApiResult, JsonBody};
use crate::proxy;
use crate::state::AppState;

fn answer(outcome: Outcome) -> ApiResult {
    Ok(match outcome {
        Ok(body) => ok(&body),
        Err(error) => json_response(StatusCode::BAD_REQUEST, &json!({ "error": error })),
    })
}

async fn overview(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&investigations::overview(&state.db).await?))
}

async fn target_reach(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    answer(investigations::set_target_reach(&state.db, &id, body.get("reach"), SETTINGS_ACTOR).await?)
}

async fn revoke_target(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    answer(investigations::revoke_target(&state.db, &id, SETTINGS_ACTOR).await?)
}

async fn add_rule(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let body = if body.is_object() { body } else { json!({}) };
    answer(investigations::add_rule(&state.db, &body, SETTINGS_ACTOR).await?)
}

async fn rule_reach(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    answer(investigations::set_rule_reach(&state.db, &id, body.get("reach"), SETTINGS_ACTOR).await?)
}

async fn revoke_rule(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    answer(investigations::revoke_rule(&state.db, &id, SETTINGS_ACTOR).await?)
}

async fn mode(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let project_id = match body.get("projectId") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    };
    answer(investigations::set_mode(&state.db, &project_id, body.get("mode"), SETTINGS_ACTOR).await?)
}

/// The run's watching bar: the watches this server's hub holds open.
async fn watches(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    let Some(hub) = state.hub.clone() else { return proxy::forward(State(state), request).await };
    match (Investigate { db: &state.db, hub: &hub }).active_watches(&id).await {
        Ok(watches) => ok(&json!({ "watches": watches })),
        Err(err) => ApiError::from(err).into_response(),
    }
}

async fn stop_watch(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    let Some(hub) = state.hub.clone() else { return proxy::forward(State(state), request).await };
    match (Investigate { db: &state.db, hub: &hub }).stop_watch(&id, true, None).await {
        Ok(Ok(mut stopped)) => {
            stopped["ok"] = json!(true);
            ok(&stopped)
        }
        Ok(Err(refusal)) => json_response(StatusCode::BAD_REQUEST, &json!({ "error": refusal.error })),
        Err(err) => ApiError::from(err).into_response(),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/workstreams/{id}/investigations/watches", get(watches))
        .route("/api/investigations/watches/{id}/stop", post(stop_watch))
        .route("/api/investigations", get(overview))
        .route("/api/investigations/targets/{id}", post(target_reach))
        .route("/api/investigations/targets/{id}/revoke", post(revoke_target))
        .route("/api/investigations/rules", post(add_rule))
        .route("/api/investigations/rules/{id}", post(rule_reach))
        .route("/api/investigations/rules/{id}/revoke", post(revoke_rule))
        .route("/api/investigations/mode", post(mode))
}
