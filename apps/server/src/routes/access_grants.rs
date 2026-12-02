//! Environment access grants: a project's grants, the install-wide inventory
//! Settings › External access shows, and revoking one. Storing an issued
//! credential and completing a setup step are still the TypeScript API's
//! (see `domain/access_grants.rs`).

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::Router;
use serde_json::json;

use crate::domain::{access_grant_store, access_grants, access_inventory};
use crate::http::{ok, query_project_id, ApiError, ApiResult};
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

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/access-grants", get(list))
        .route("/api/access-inventory", get(inventory))
        .route("/api/access-grants/{id}/revoke", post(revoke))
}
