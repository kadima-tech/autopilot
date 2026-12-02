//! Environment access grants: a project's grants, the install-wide inventory
//! Settings › External access shows, revoking one, storing its issued
//! credential and completing a setup step.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::{access_grant_store, access_grants, access_inventory};
use crate::http::{ok, query_project_id, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

async fn list(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let Some(project_id) = query_project_id(&query) else { return Err(ApiError::bad_request("projectId is required")) };
    Ok(ok(&json!({ "grants": access_grant_store::list_grants(&state.db, &project_id).await? })))
}

async fn inventory(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "grants": access_inventory::list_access_inventory(&state.db).await? })))
}

async fn revoke(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let Some(grant) = access_grants::revoke_access(&state.db, &id).await? else { return Err(ApiError::not_found("Unknown access grant")) };
    Ok(ok(&json!({ "ok": true, "grant": grant })))
}

async fn credential(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let ciphertext = body.get("ciphertext").cloned().unwrap_or(Value::Null);
    let grant = access_grants::store_access_credential(&state.db, &id, &ciphertext).await?.map_err(ApiError::bad_request)?;
    Ok(ok(&json!({ "ok": true, "grant": grant })))
}

async fn complete_step(State(state): State<AppState>, Path((id, step_id)): Path<(String, String)>) -> ApiResult {
    let grant = access_grants::complete_setup_step(&state.db, &id, &step_id).await?.map_err(ApiError::bad_request)?;
    Ok(ok(&json!({ "ok": true, "grant": grant })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/access-grants", get(list))
        .route("/api/access-inventory", get(inventory))
        .route("/api/access-grants/{id}/revoke", post(revoke))
        .route("/api/access-grants/{id}/credential", post(credential))
        .route("/api/access-grants/{id}/steps/{step_id}/complete", post(complete_step))
}
