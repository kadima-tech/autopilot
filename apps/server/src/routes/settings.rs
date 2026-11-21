//! `GET /api/settings`. Saving settings (`PUT`/`POST`) is a command the
//! TypeScript API still runs; this server forwards those methods to it.

use axum::extract::State;
use axum::routing::get;
use axum::Router;

use crate::domain::app_settings::app_settings_view;
use crate::http::{ok, ApiResult};
use crate::state::AppState;

async fn settings(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&app_settings_view(&state.db).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/settings", get(settings))
}
