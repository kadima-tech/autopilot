//! The project read model: `GET /api/projects`, `GET /api/projects/:id` and
//! a project's tracker connections (`GET /api/projects/:id/integrations`).
//! Writes are commands.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::{project_integrations, projects, views};
use crate::http::{json_response, ok, ApiResult};
use crate::profile_scope;
use crate::state::AppState;

fn not_found() -> axum::response::Response {
    json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" }))
}

async fn list(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "projects": views::list_project_views(&state.db, &[], Some(&profile_scope::current())).await? })))
}

async fn detail(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    Ok(match views::load_project_view(&state.db, &project_id).await? {
        Some(project) => ok(&json!({ "project": project })),
        None => not_found(),
    })
}

async fn integrations(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    if !projects::exists(&state.db, &project_id).await? {
        return Ok(not_found());
    }
    let trackers = crate::plugins::plugins_in_effect(&state.db).await?.trackers;
    let integrations = project_integrations::list_project_integration_views(&state.db, &project_id, &trackers).await?;
    Ok(ok(&json!({ "integrations": integrations })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/projects", get(list))
        .route("/api/projects/{project_id}", get(detail))
        .route("/api/projects/{project_id}/integrations", get(integrations))
}
