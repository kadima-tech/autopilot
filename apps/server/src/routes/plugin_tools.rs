//! The plugin tool route and the plugin host's link, with
//! `AUTOPILOT_PLUGIN_HOST=rust`. Port of `apps/api/src/plugins/routes.ts`.
//!
//! `POST /api/agent/tools/call/:key` is public like the other agent tool
//! routes: the bearer token is the run's or turn's own, and a call is allowed
//! only while that lease holds a live grant for the tool.
//!
//! `POST /api/internal/plugin-host` is how the TypeScript API's copy of the
//! runtime calls an installed plugin, whose only process is this server's.
//! It is outside operator auth and accepts only the secret this server gave
//! its child.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use serde_json::{json, Value};

use super::agent_tools::{object, run_token};
use crate::domain::plugin_tools::tool_caller;
use crate::domain::tools::check_tool_access;
use crate::http::{json_response, ApiResult, JsonBody};
use crate::plugin_host::LINK_HEADER;
use crate::state::AppState;

fn refusal(status: StatusCode, error: &str) -> ApiResult {
    Ok(json_response(status, &json!({ "ok": false, "error": error })))
}

async fn call(State(state): State<AppState>, Path(key): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let host = state.plugin_host.as_ref().expect("routed only with a plugin host");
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

async fn link(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    let presented = headers.get(LINK_HEADER).and_then(|value| value.to_str().ok());
    let Some(host) = state.plugin_host.as_ref().filter(|host| host.link_authorized(presented)) else {
        let error = "Only the control plane's own TypeScript API may call its plugins here";
        return json_response(StatusCode::UNAUTHORIZED, &json!({ "ok": false, "error": error }));
    };
    let text = |name: &str| body.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    match host.call_isolated(&text("pluginId"), &text("method"), params).await {
        Ok(result) => json_response(StatusCode::OK, &json!({ "result": result })),
        Err(error) => json_response(StatusCode::BAD_GATEWAY, &json!({ "error": error })),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/agent/tools/call/{key}", post(call))
}

/// Outside operator auth: the link's own secret is the check.
pub fn link_routes() -> Router<AppState> {
    Router::new().route("/api/internal/plugin-host", post(link))
}
