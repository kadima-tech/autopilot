//! `GET /api/design/capabilities?projectId=`: the output modes, reference
//! packs and harnesses a project can use for a design review, each with why.
//! `GET /api/design/reviews` and `GET /api/design/reviews/:id`: the reviews
//! attached to a project, a design ticket or the feature it serves, and one
//! review in full.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::design_review::{list_design_review_summaries, load_design_capabilities, load_design_review_view, DesignReviewFilter};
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

async fn reviews(State(state): State<AppState>, Query(params): Query<HashMap<String, String>>) -> ApiResult {
    let param = |name: &str| {
        params.get(name).map(|value| autopilot_contracts::js::trim(value).to_string()).filter(|value| !value.is_empty())
    };
    let filter = DesignReviewFilter {
        project_id: param("projectId"),
        project_task_id: param("projectTaskId"),
        design_for_task_id: param("designForTaskId"),
    };
    Ok(ok(&json!({ "reviews": crate::profile_scope::own_list(&state.db, &list_design_review_summaries(&state.db, &filter).await?).await? })))
}

async fn review(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(match load_design_review_view(&state.db, &id).await? {
        Some(review) => ok(&json!({ "review": review })),
        None => json_response(StatusCode::NOT_FOUND, &json!({ "error": "unknown design review" })),
    })
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/design/capabilities", get(capabilities))
        .route("/api/design/reviews", get(reviews))
        .route("/api/design/reviews/{id}", get(review))
}
