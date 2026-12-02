//! Settings reads: the accounts across harnesses, the vault, and the vault
//! settings screen. No credential value or ciphertext is returned. Rotating
//! the vault key (`GET /api/vault/rotation`) and every write are still the
//! TypeScript API's.

use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::{accounts, vault};
use crate::http::{ok, ApiResult};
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

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/accounts", get(list_accounts))
        .route("/api/vault", get(read_vault))
        .route("/api/vault/settings", get(settings))
}
