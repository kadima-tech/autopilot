//! Settings reads: the accounts across harnesses, the vault, the vault
//! settings screen, a project's vault and what rotating the vault key
//! re-encrypts. Only the rotation read returns ciphertext, which the native
//! app opens locally. The vault writes are commands (`domain::commands`);
//! the account commands are still the TypeScript API's.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::{accounts, project_vault, projects, vault};
use crate::http::{json_response, ok, ApiResult};
use crate::state::AppState;

async fn list_accounts(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "accounts": accounts::list(&state.db).await? })))
}

/// The vault as the native app reads it for display and recovery.
async fn read_vault(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "vault": vault::vault(&state.db).await? })))
}

async fn settings(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&vault::settings(&state.db).await?))
}

/// The native app opens each value locally, re-encrypts it under a new key
/// and sends the result back as one command; no key or plaintext comes here.
async fn rotation(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&vault::rotation(&state.db).await?))
}

async fn project(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    if !projects::exists(&state.db, &project_id).await? {
        return Ok(json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" })));
    }
    Ok(ok(&json!({ "vault": project_vault::project_vault(&state.db, &project_id).await? })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/accounts", get(list_accounts))
        .route("/api/vault", get(read_vault))
        .route("/api/vault/settings", get(settings))
        .route("/api/vault/rotation", get(rotation))
        .route("/api/projects/{project_id}/vault", get(project))
}
