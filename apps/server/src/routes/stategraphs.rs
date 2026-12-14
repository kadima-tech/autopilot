use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::projects;
use crate::http::{error, ok, ApiResult};
use crate::plugins::formal_stategraph;
use crate::state::AppState;

async fn list(State(state): State<AppState>, Path(id): Path<String>, Query(params): Query<HashMap<String, String>>) -> ApiResult {
    if !projects::exists(&state.db, &id).await? {
        return Ok(error(StatusCode::NOT_FOUND, "Unknown project"));
    }
    let workstream = params.get("workstreamId").filter(|value| !value.is_empty());
    let number = params.get("number").and_then(|value| value.parse::<i64>().ok());
    let runs = formal_stategraph::runs(&state.db, &id, workstream.map(String::as_str), number).await?;
    Ok(ok(&json!({ "runs": runs.iter().map(formal_stategraph::run_summary).collect::<Vec<_>>() })))
}

async fn one(State(state): State<AppState>, Path((id, run)): Path<(String, String)>) -> ApiResult {
    Ok(match formal_stategraph::run_of(&state.db, &id, &run).await? {
        Some(found) => ok(&json!({ "run": found, "verdict": formal_stategraph::verdict_sentence(&found) })),
        None => error(StatusCode::NOT_FOUND, "Unknown chart run"),
    })
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/projects/{id}/stategraphs", get(list)).route("/api/projects/{id}/stategraphs/{run}", get(one))
}
