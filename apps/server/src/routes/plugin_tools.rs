//! The plugin tool route. Port of `apps/api/src/plugins/routes.ts`.
//!
//! `POST /api/agent/tools/call/:key` is public like the other agent tool
//! routes: the bearer token is the run's or turn's own, and a call is allowed
//! only while that lease holds a live grant for the tool.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use serde_json::json;

use super::agent_tools::{object, run_token};
use crate::domain::plugin_tools::tool_caller;
use crate::domain::tools::check_tool_access;
use crate::http::{json_response, ApiResult, JsonBody};
use crate::state::AppState;

fn refusal(status: StatusCode, error: &str) -> ApiResult {
    Ok(json_response(status, &json!({ "ok": false, "error": error })))
}

async fn call(State(state): State<AppState>, Path(key): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let host = &state.plugin_host;
    let mut body = object(body);
    let token = run_token(&headers, &body);
    if token.is_empty() {
        return refusal(StatusCode::UNAUTHORIZED, "Missing run token");
    }
    if !host.has_tool(&key) {
        return refusal(StatusCode::NOT_FOUND, &format!("There is no tool \"{key}\" on this control plane"));
    }
    let Some((lease_id, caller)) = tool_caller(&state.db, &token).await? else {
        return refusal(StatusCode::UNAUTHORIZED, "This run token is invalid or expired");
    };
    if let Some(error) = check_tool_access(&state.db, &lease_id, &caller.project_id, &caller.role, &key).await? {
        return refusal(StatusCode::FORBIDDEN, &error);
    }
    let input = body.remove("input").filter(|input| !input.is_null()).unwrap_or_else(|| json!({}));
    match host.call_tool(&key, input, &caller).await {
        Ok(result) => Ok(json_response(StatusCode::OK, &json!({ "ok": true, "result": result }))),
        Err(error) => refusal(StatusCode::BAD_GATEWAY, &error),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/agent/tools/call/{key}", post(call))
}
