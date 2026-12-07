//! `GET /api/workstreams/:id/diff` and `GET /api/runs/:id/diff`
//! (`domain/diffs.rs`).

use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;

use crate::domain::diffs::{run_diff, workstream_diff, DiffAnswer};
use crate::http::{json_response, ApiError};
use crate::state::AppState;

fn respond(answer: Result<DiffAnswer, sqlx::Error>) -> Response {
    match answer {
        Ok(DiffAnswer::Json(status, value)) => json_response(status, &value),
        Err(err) => axum::response::IntoResponse::into_response(ApiError::from(err)),
    }
}

async fn workstream(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    respond(workstream_diff(&state.db, &state.config.data_dir, &state.hub, &state.plugin_host, &id).await)
}

async fn run(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    respond(run_diff(&state.db, &state.plugin_host, &id).await)
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/workstreams/{id}/diff", get(workstream)).route("/api/runs/{id}/diff", get(run))
}
