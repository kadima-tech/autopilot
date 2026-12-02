//! `GET /api/design/capabilities?projectId=`: the output modes, reference
//! packs and harnesses a project can use for a design review, each with why.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::design_review::load_design_capabilities;
use crate::http::{json_response, ok, ApiResult};
use crate::state::AppState;

async fn capabilities(State(state): State<AppState>, Query(params): Query<HashMap<String, String>>) -> ApiResult {
    let project_id = params.get("projectId").map(|id| autopilot_contracts::js::trim(id)).unwrap_or_default();
    if project_id.is_empty() {
        return Ok(json_response(StatusCode::BAD_REQUEST, &json!({ "error": "projectId is required" })));
    }
    Ok(match load_design_capabilities(&state.db, project_id).await? {
        Some(capabilities) => ok(&json!({ "capabilities": capabilities })),
        None => json_response(StatusCode::NOT_FOUND, &json!({ "error": "unknown project" })),
    })
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/design/capabilities", get(capabilities))
}
