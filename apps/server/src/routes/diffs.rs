//! `GET /api/workstreams/:id/diff` and `GET /api/runs/:id/diff`
//! (`domain/diffs.rs`); a request only the TypeScript handler can answer is
//! forwarded to it unchanged.

use axum::extract::{Path, Request, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;

use crate::domain::diffs::{run_diff, workstream_diff, DiffAnswer};
use crate::http::{json_response, ApiError};
use crate::proxy;
use crate::state::AppState;

async fn respond(state: AppState, request: Request, answer: Result<DiffAnswer, sqlx::Error>) -> Response {
    match answer {
        Ok(DiffAnswer::Json(status, value)) => json_response(status, &value),
        Ok(DiffAnswer::Forward) => proxy::forward(State(state), request).await,
        Err(err) => axum::response::IntoResponse::into_response(ApiError::from(err)),
    }
}

async fn workstream(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    let answer = workstream_diff(&state.db, &state.config.data_dir, state.hub.as_deref(), state.plugin_host.as_deref(), &id).await;
    respond(state, request, answer).await
}

async fn run(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    let answer = run_diff(&state.db, state.plugin_host.as_deref(), &id).await;
    respond(state, request, answer).await
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/workstreams/{id}/diff", get(workstream)).route("/api/runs/{id}/diff", get(run))
}
