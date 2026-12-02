//! `GET /api/harnesses`: every harness in effect, with what runtimes report
//! about it and the accounts set up for it. "Not installed" is a state, not
//! a 404.

use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::views::list_harness_views;
use crate::http::{ok, ApiResult};
use crate::state::AppState;

async fn list(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "harnesses": list_harness_views(&state.db).await? })))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/harnesses", get(list))
}
