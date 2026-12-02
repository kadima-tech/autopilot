//! `GET /api/projects/:id/mcps`: the project's MCP servers for its MCPs tab,
//! each one's state, which of its credentials are stored (never a value) and
//! the agents granted it, plus the agents the project can grant. Writes are
//! the `project.mcp.*` commands.

use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;

use crate::domain::project_mcps;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn list(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    let mut conn = state.db.acquire().await?;
    let view = project_mcps::list_project_mcps(&mut conn, &project_id).await?.ok_or_else(|| ApiError::not_found("Unknown project"))?;
    Ok(ok(&view))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/projects/{project_id}/mcps", get(list))
}
