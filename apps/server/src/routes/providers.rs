//! Where changes can go, read live from the forge plugins: `GET
//! /api/providers` and `GET /api/forges/repository-owners`. Port of the
//! routes in `apps/api/src/routes.ts`, answered through the plugin host
//! (`AUTOPILOT_PLUGIN_HOST=rust`); with `typescript` they are forwarded.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::http::{ok, ApiResult};
use crate::state::AppState;

async fn providers(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let host = state.plugin_host.as_ref().expect("routed only with a plugin host");
    let refresh = query.get("refresh").is_some_and(|value| value == "1");
    Ok(ok(&json!({ "providers": host.providers(refresh).await })))
}

async fn repository_owners(State(state): State<AppState>) -> ApiResult {
    let host = state.plugin_host.as_ref().expect("routed only with a plugin host");
    Ok(ok(&host.repository_owners().await))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/providers", get(providers)).route("/api/forges/repository-owners", get(repository_owners))
}
