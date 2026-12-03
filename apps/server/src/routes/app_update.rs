//! The control plane's build and its updates: `GET /api/version` and
//! `GET /api/updates` (`domain/app_update.rs`).

use axum::extract::State;
use axum::routing::get;
use axum::Router;

use crate::domain::app_update;
use crate::http::{ok, ApiResult};
use crate::state::AppState;

async fn version() -> ApiResult {
    Ok(ok(&app_update::snapshot()))
}

async fn updates(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&app_update::poll(&state.db).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/version", get(version)).route("/api/updates", get(updates))
}
