//! Project memory: search, detail, index state, the candidate inbox, a run's
//! memory context, sharing, corrections, index rebuilds, and the agent tool
//! that proposes a candidate.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Map, Value};

use autopilot_contracts::js;
use autopilot_contracts::memory::{MemoryCandidateInput, MemoryCorrection, MemoryQuery, MemoryShareInput};

use crate::domain::memory;
use crate::http::{ok, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

/// Every failure answers `{ ok: false, error }`, with the status its message
/// implies, as `statusFor` in the TypeScript routes decides it.
fn status_for(message: &str) -> StatusCode {
    let lower = message.to_lowercase();
    if lower.contains("not found") {
        StatusCode::NOT_FOUND
    } else if lower.contains("invalid or expired") || lower.contains("token") {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::BAD_REQUEST
    }
}

fn failed(message: String) -> ApiError {
    ApiError::new(status_for(&message), message)
}

fn failure(err: anyhow::Error) -> ApiError {
    let message = match err.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Database(database)) => database.message().to_string(),
        _ => err.to_string(),
    };
    failed(message)
}

fn parse<T: autopilot_contracts::Contract>(value: &Value) -> Result<T, ApiError> {
    autopilot_contracts::parse_or_empty(Some(value)).map_err(|err| failed(err.message().to_string()))
}

async fn search(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let query: MemoryQuery = parse(&Value::Object(query.into_iter().map(|(k, v)| (k, Value::String(v))).collect::<Map<_, _>>()))?;
    let response = memory::search(&state.db, &project_id, &query).await.map_err(failure)?;
    let mut answer = serde_json::to_value(response).map_err(anyhow::Error::from)?;
    answer["ok"] = json!(true);
    Ok(ok(&answer))
}

async fn status(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    let index = memory::index_state(&state.db, &project_id).await.map_err(failure)?;
    Ok(ok(&json!({ "ok": true, "index": index })))
}

async fn worker_contexts(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    let contexts = memory::list_worker_contexts(&state.db, &project_id, 8).await.map_err(failure)?;
    Ok(ok(&json!({ "ok": true, "contexts": contexts })))
}

async fn candidates(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let status = query.get("status").map_or("pending", String::as_str);
    let candidates = memory::list_candidates(&state.db, &project_id, status, 20).await.map_err(failure)?;
    Ok(ok(&json!({ "ok": true, "candidates": candidates })))
}

async fn detail(State(state): State<AppState>, Path((project_id, id)): Path<(String, String)>) -> ApiResult {
    let detail = memory::get(&state.db, &project_id, &id).await.map_err(failure)?;
    Ok(ok(&json!({ "ok": true, "memory": detail })))
}

async fn share(
    State(state): State<AppState>,
    Path((project_id, id)): Path<(String, String)>,
    JsonBody(body): JsonBody,
) -> ApiResult {
    let input: MemoryShareInput = parse(&body)?;
    let detail = memory::share(&state.db, &project_id, &id, &input.project_id).await.map_err(failure)?;
    Ok(ok(&json!({ "ok": true, "memory": detail })))
}

async fn correct(
    State(state): State<AppState>,
    Path((project_id, id)): Path<(String, String)>,
    JsonBody(body): JsonBody,
) -> ApiResult {
    let input: MemoryCorrection = parse(&body)?;
    let detail = memory::correct(&state.db, &project_id, &id, &input).await.map_err(failure)?;
    Ok(ok(&json!({ "ok": true, "memory": detail })))
}

async fn rebuild_index(State(state): State<AppState>, Path(project_id): Path<String>) -> ApiResult {
    let index = memory::start_rebuild(&state.db, &state.memory_rebuilds, &project_id).await.map_err(failure)?;
    Ok(ok(&json!({ "ok": true, "index": index })))
}

async fn workstream_context(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let context = memory::worker_context_for_workstream(&state.db, &id).await.map_err(|err| failure(err.into()))?;
    Ok(ok(&json!({ "ok": true, "context": context })))
}

/// `autopilot memory propose`: a run's candidate learning, never a durable memory.
async fn propose_candidate(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = if body.is_null() { json!({}) } else { body };
    let token = super::agent_tools::bearer(&headers).unwrap_or_else(|| js::trim(&js::to_string(body.get("token")).unwrap_or_default()).to_string());
    let input: MemoryCandidateInput = parse(&body)?;
    let (candidate, duplicate) = memory::propose_candidate(&state.db, &token, &input).await.map_err(failure)?;
    Ok(ok(&json!({
        "ok": true,
        "result": {
            "candidateId": candidate.id,
            "status": candidate.status,
            "duplicate": duplicate,
            "message": "Candidate learning recorded for the PM to assess. No memory was written.",
        },
    })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agent/tools/memory-candidate", post(propose_candidate))
        .route("/api/agent/tools/memory", post(propose_candidate))
        .route("/api/projects/{project_id}/memories", get(search))
        .route("/api/projects/{project_id}/memories/status", get(status))
        .route("/api/projects/{project_id}/memories/worker-contexts", get(worker_contexts))
        .route("/api/projects/{project_id}/memories/candidates", get(candidates))
        .route("/api/projects/{project_id}/memories/rebuild-index", post(rebuild_index))
        .route("/api/projects/{project_id}/memories/{id}", get(detail).patch(correct))
        .route("/api/projects/{project_id}/memories/{id}/share", post(share))
        .route("/api/workstreams/{id}/memory-context", get(workstream_context))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_follow_the_message() {
        assert_eq!(status_for("Memory not found"), StatusCode::NOT_FOUND);
        assert_eq!(status_for("Invalid or expired worker token"), StatusCode::UNAUTHORIZED);
        assert_eq!(status_for("A memory is already visible to its project"), StatusCode::BAD_REQUEST);
    }
}
