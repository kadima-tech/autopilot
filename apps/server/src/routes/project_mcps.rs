//! `GET /api/projects/:id/mcps`: the project's MCP servers for its MCPs tab,
//! each one's state, which of its credentials are stored (never a value) and
//! the agents granted it, plus the agents the project can grant. Writes are
//! the `project.mcp.*` commands. Also where the browser returns after signing
//! in to an OAuth MCP server (`project.mcp.oauth.start`).

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use autopilot_contracts::stream::StreamHintKind;

use crate::domain::mcp_oauth::{self, CallbackQuery};
use crate::domain::project_mcps;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn list(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    let mut conn = state.db.acquire().await?;
    let view = project_mcps::list_project_mcps(&mut conn, &project_id).await?.ok_or_else(|| ApiError::not_found("Unknown project"))?;
    Ok(ok(&view))
}

/// Public: the single-use `state` it carries is the proof. The answer is a
/// page saying the server is connected, or why it is not.
async fn oauth_callback(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let take = |key: &str| query.get(key).cloned();
    let callback = CallbackQuery { state: take("state"), code: take("code"), error: take("error"), error_description: take("error_description") };
    let result = mcp_oauth::finish(&state.db, &callback).await?;
    let mut conn = state.db.acquire().await?;
    crate::stream::publish_hint(&mut conn, StreamHintKind::Projects).await?;
    let status = if result.is_ok() { StatusCode::OK } else { StatusCode::BAD_REQUEST };
    let headers = [(header::CACHE_CONTROL, "no-store"), (header::CONTENT_TYPE, "text/html; charset=utf-8")];
    Ok((status, headers, mcp_oauth::callback_page(&result)).into_response())
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/projects/{project_id}/mcps", get(list)).route("/api/mcp-oauth/callback", get(oauth_callback))
}
