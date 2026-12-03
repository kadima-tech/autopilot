//! `GET /api/import/conductor`: the Conductor catalog's repositories as
//! import candidates, read fresh on every call so the user can keep working
//! in Conductor. Port of the route in `apps/api/src/routes.ts`.

use axum::extract::State;
use axum::routing::get;
use axum::Router;

use crate::domain::conductor;
use crate::http::{ok, ApiResult};
use crate::state::AppState;

async fn status(State(state): State<AppState>) -> ApiResult {
    crate::plugins::refresh_harness_registry(&state.db).await?;
    Ok(ok(&conductor::load_import_status(&state.db).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/import/conductor", get(status))
}
