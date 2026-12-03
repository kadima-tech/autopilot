//! `GET /api/supervisor`: the operator's portfolio (port of the read in
//! `apps/api/src/supervisor-routes.ts`). Sending to and stopping the Head of
//! Product start and stop turns, so `POST /api/supervisor/…` is forwarded.

use axum::extract::State;
use axum::routing::get;
use axum::Router;

use crate::domain::supervisor;
use crate::http::{ok, ApiResult};
use crate::state::AppState;

async fn overview(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&supervisor::overview(&state.db).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/supervisor", get(overview))
}
