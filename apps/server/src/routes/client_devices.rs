//! Trusted client devices: the list, and the operator's approve, reject and
//! remove decisions, each answered with the list as it now stands. A device
//! registers itself with the `device.register` command.

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::Router;
use serde_json::json;

use crate::domain::approvals::{self, Decision, Subject};
use crate::domain::client_devices;
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn list(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "devices": client_devices::list(&state.db).await? })))
}

async fn decide(state: &AppState, id: &str, decision: Decision) -> ApiResult {
    if !approvals::decide(&state.db, Subject::Device, id, decision, SETTINGS_ACTOR, None).await? {
        return Err(ApiError::not_found("Unknown client device"));
    }
    Ok(ok(&json!({ "ok": true, "devices": client_devices::list(&state.db).await? })))
}

async fn approve(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    decide(&state, &id, Decision::Approve).await
}

async fn reject(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    decide(&state, &id, Decision::Reject).await
}

async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    decide(&state, &id, Decision::Remove).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/client-devices", get(list))
        .route("/api/client-devices/{id}/approve", post(approve))
        .route("/api/client-devices/{id}/reject", post(reject))
        .route("/api/client-devices/{id}/remove", post(remove))
}
