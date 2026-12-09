//! The global capture tray: `GET /api/note-captures` and
//! `GET /api/note-captures/:id`. The only note list not scoped to a project:
//! it holds intake records, and a filed one points at its project note.

use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::note_capture;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn list(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "captures": note_capture::list(&state.db, &crate::profile_scope::current()).await? })))
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let capture = note_capture::get(&state.db, &id).await?.ok_or_else(|| ApiError::not_found("Unknown note capture"))?;
    Ok(ok(&json!({ "capture": capture })))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/note-captures", get(list)).route("/api/note-captures/{id}", get(detail))
}
