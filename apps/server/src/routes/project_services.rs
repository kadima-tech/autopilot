//! `GET /api/projects/:id/services`: the services the project's committed
//! compose file declares, each with its state on the computers that run it
//! (`domain::project_services`). Read only: the file is the configuration.

use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;

use crate::domain::project_services;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn list(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    let view = project_services::project_services(&state.db, &project_id).await?.ok_or_else(|| ApiError::not_found("Unknown project"))?;
    Ok(ok(&view))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/projects/{project_id}/services", get(list))
}
