//! `GET /api/settings`, and saving them with `PUT`/`POST`, which runs the
//! `app.settings.update` command.

use axum::extract::State;
use axum::routing::get;

use crate::http::JsonBody;
use axum::Router;

use crate::domain::app_settings::app_settings_view;
use crate::http::{ok, ApiResult};
use crate::state::AppState;

async fn save(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    crate::routes::commands::save_settings(&state, &body).await
}

async fn settings(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&app_settings_view(&state.db).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/settings", get(settings).put(save).post(save))
}
