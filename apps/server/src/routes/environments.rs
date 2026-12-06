//! A project's environment ledger, read through the plugin host. Port of `GET
//! /api/projects/:id/environments` in `apps/api/src/routes.ts`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::{environments, projects};
use crate::http::{json_response, ok, ApiResult};
use crate::state::AppState;

async fn ledger(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    if !projects::exists(&state.db, &id).await? {
        return Ok(json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" })));
    }
    Ok(ok(&json!({ "ledger": environments::ledger(&state.db, &state.plugin_host, &id).await? })))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/projects/{id}/environments", get(ledger))
}
