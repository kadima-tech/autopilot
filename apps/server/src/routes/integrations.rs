//! `POST /api/projects/:id/integrations/:integrationId/sync`: the
//! `project.integration.sync` command for one connection. Port of the route in
//! `apps/api/src/routes.ts`, served with `AUTOPILOT_PLUGIN_HOST=rust`; with
//! `typescript` it is forwarded.

use axum::extract::{Path, State};
use axum::routing::post;
use axum::Router;
use serde_json::json;

use crate::http::ApiResult;
use crate::state::AppState;

async fn sync(State(state): State<AppState>, Path((project_id, integration_id)): Path<(String, String)>) -> ApiResult {
    let payload = json!({ "projectId": project_id, "integrationId": integration_id });
    crate::routes::commands::run_unkeyed(&state, "project.integration.sync", &payload).await
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/projects/{project_id}/integrations/{integration_id}/sync", post(sync))
}
