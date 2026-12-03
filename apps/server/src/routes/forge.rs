//! A workstream's change request and CI, read live from its forge through
//! the plugin host (`AUTOPILOT_PLUGIN_HOST=rust`; with `typescript` they are
//! forwarded). Port of the routes in `apps/api/src/routes.ts`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, put};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::change_sync::read_change;
use crate::domain::repository_ci::{CiAnswer, CiFailure, RepositoryCi};
use crate::http::{json_response, ok, ApiResult, JsonBody};
use crate::plugin_host::PluginHost;
use crate::state::AppState;

fn host(state: &AppState) -> &PluginHost {
    state.plugin_host.as_deref().expect("routed only with a plugin host")
}

/// `ciError`: a refusal's failure as its status; 401 is never used, a client reads it as "your token is gone".
fn ci_error(failure: CiFailure) -> Response {
    let status = match failure.failure.as_deref() {
        Some("denied") => StatusCode::FORBIDDEN,
        Some("no_connection") => StatusCode::CONFLICT,
        Some(_) => StatusCode::BAD_GATEWAY,
        None if failure.message.starts_with("unknown") => StatusCode::NOT_FOUND,
        None => StatusCode::BAD_REQUEST,
    };
    let mut body = json!({ "error": failure.message });
    if let Some(reason) = failure.failure.filter(|reason| !reason.is_empty()) {
        body["failure"] = json!(reason);
    }
    json_response(status, &body)
}

fn ci_answer(answer: CiAnswer) -> Response {
    match answer {
        Ok(view) => ok(&view),
        Err(failure) => ci_error(failure),
    }
}

async fn change(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(match read_change(&state.db, host(&state), &id).await? {
        Ok(change) => ok(&json!({ "change": change })),
        Err(failure) => {
            let status = StatusCode::from_u16(failure.code).unwrap_or(StatusCode::BAD_REQUEST);
            json_response(status, &json!({ "error": failure.error }))
        }
    })
}

async fn ci(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(ci_answer(RepositoryCi::new(&state.db, host(&state)).view(&id).await?))
}

async fn ci_source(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let ci = RepositoryCi::new(&state.db, host(&state));
    let field = |name: &str| body.get(name).and_then(Value::as_str);
    if let Err(failure) = ci.assign(&id, field("provider"), field("target")).await? {
        return Ok(ci_error(failure));
    }
    Ok(ci_answer(ci.view(&id).await?))
}

async fn ci_run(State(state): State<AppState>, Path((id, run_id)): Path<(String, String)>) -> ApiResult {
    Ok(ci_answer(RepositoryCi::new(&state.db, host(&state)).run(&id, &run_id).await?))
}

async fn project_ci(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(ci_answer(RepositoryCi::new(&state.db, host(&state)).project(&id).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/workstreams/{id}/change", get(change))
        .route("/api/workstreams/{id}/ci", get(ci))
        .route("/api/workstreams/{id}/ci-source", put(ci_source))
        .route("/api/workstreams/{id}/ci/runs/{run_id}", get(ci_run))
        .route("/api/projects/{id}/ci", get(project_ci))
}
