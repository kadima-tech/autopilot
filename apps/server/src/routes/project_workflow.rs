//! `GET`/`PUT /api/projects/:id/workflow`: a project's stored workflow, or
//! the default when it never saved one. The TypeScript API answers the same
//! way (`apps/api/src/domain/project-workflow.ts`) for a control plane that
//! runs it alone, as the cluster image does; `tests/parity.rs` holds the two
//! together.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use autopilot_contracts::project_workflow::ProjectWorkflow;

use crate::domain::project_workflow::{load_project_workflow, save_project_workflow};
use crate::http::{json_response, ok, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

fn unknown_project() -> ApiError {
    ApiError::not_found("Unknown project.")
}

async fn read(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let view = load_project_workflow(&state.db, &id).await?.ok_or_else(unknown_project)?;
    Ok(ok(&view))
}

/// The body is `{ workflow }`, the document `GET` answers with. A refused
/// workflow is a 400 whose `error` says why and whose `issues` say where.
async fn save(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    if load_project_workflow(&state.db, &id).await?.is_none() {
        return Err(unknown_project());
    }
    let Some(document) = body.get("workflow").filter(|value| !value.is_null()) else {
        return Err(ApiError::bad_request("Give the workflow to save as { workflow }."));
    };
    let workflow: ProjectWorkflow = match autopilot_contracts::parse(document) {
        Ok(workflow) => workflow,
        Err(err) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "ok": false, "error": err.message(), "issues": err.issues }),
            ))
        }
    };
    let view = save_project_workflow(&state.db, &id, workflow).await?.ok_or_else(unknown_project)?;
    let mut answer = serde_json::to_value(&view).map_err(anyhow::Error::from)?;
    answer["ok"] = Value::Bool(true);
    Ok(ok(&answer))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/projects/{id}/workflow", get(read).put(save))
}
