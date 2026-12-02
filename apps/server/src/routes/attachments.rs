//! `GET /api/attachments/:id`: an attached image's bytes. Images are
//! referenced by id from the event log, so the timeline renders them without
//! a browser-side object URL that dies on reload.

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::attachments::read_attachment;
use crate::http::{json_response, ApiResult};
use crate::state::AppState;

async fn read(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let Some(stored) = read_attachment(&state.db, &state.config.data_dir, &id).await? else {
        return Ok(json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" })));
    };
    let mime_type = if stored.mime_type.is_empty() { "application/octet-stream".to_string() } else { stored.mime_type };
    Ok((
        [
            (header::CACHE_CONTROL, "private, max-age=31536000, immutable".to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CONTENT_TYPE, mime_type),
        ],
        stored.bytes,
    )
        .into_response())
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/attachments/{id}", get(read))
}
