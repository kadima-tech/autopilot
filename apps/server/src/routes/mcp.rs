//! MCP client and grant settings, and the endpoint's self-description. Port
//! of `apps/api/src/mcp-routes.ts`. `POST /api/mcp`, the protocol itself, is
//! still answered by the TypeScript API: this server forwards a method it has
//! no handler for.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::Router;
use serde_json::{json, Value};

use autopilot_contracts::mcp::{McpClientCreateInput, McpGrantInput, MCP_SCOPES};

use crate::domain::mcp_access::{self, McpRefusal};
use crate::http::{json_response, ok, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

/// A refusal or invalid input is a 400; anything else is a failure, a 500.
fn failed(err: anyhow::Error) -> ApiError {
    match err.downcast_ref::<McpRefusal>() {
        Some(refusal) => ApiError::bad_request(refusal.0.clone()),
        None => ApiError::from(err),
    }
}

fn parse<T: autopilot_contracts::Contract>(body: &Value) -> Result<T, ApiError> {
    autopilot_contracts::parse_or_empty(Some(body)).map_err(|err| ApiError::bad_request(err.message()))
}

async fn describe() -> Response {
    ok(&json!({
        "name": "autopilot-mcp",
        "transport": "http-json-rpc",
        "endpoint": "/api/mcp",
        "authentication": "Authorization: Bearer <client token>",
        "protocolVersions": ["2025-03-26", "2024-11-05"],
        "scopes": MCP_SCOPES,
        "discovery": "POST /api/mcp with the initialize and tools/list methods",
    }))
}

async fn list_clients(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "clients": mcp_access::list_mcp_clients(&state.db).await? })))
}

async fn create_client(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let input: McpClientCreateInput = parse(&body)?;
    let (client, token) = mcp_access::create_mcp_client(&state.db, &input).await.map_err(failed)?;
    Ok(json_response(StatusCode::CREATED, &json!({ "ok": true, "client": client, "token": token })))
}

async fn revoke_client(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    if !mcp_access::revoke_mcp_client(&state.db, &id).await? {
        return Err(ApiError::not_found("Unknown or already revoked MCP client."));
    }
    Ok(ok(&json!({ "ok": true })))
}

async fn rotate_client(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let Some((client, token)) = mcp_access::rotate_mcp_client_token(&state.db, &id).await? else {
        return Err(ApiError::not_found("Unknown or revoked MCP client."));
    };
    Ok(ok(&json!({ "ok": true, "client": client, "token": token })))
}

async fn set_grant(
    State(state): State<AppState>,
    Path((id, project_id)): Path<(String, String)>,
    JsonBody(body): JsonBody,
) -> ApiResult {
    let input: McpGrantInput = parse(&body)?;
    let grant = mcp_access::set_mcp_grant(&state.db, &id, &project_id, &input.scopes).await.map_err(failed)?;
    Ok(ok(&json!({ "ok": true, "grant": grant })))
}

async fn revoke_grant(State(state): State<AppState>, Path((id, project_id)): Path<(String, String)>) -> ApiResult {
    if !mcp_access::revoke_mcp_grant(&state.db, &id, &project_id).await? {
        return Err(ApiError::not_found("No live grant for that client and project."));
    }
    Ok(ok(&json!({ "ok": true })))
}

/// `?clientId=&projectId=&limit=`: blank filters are ignored, and `limit` is
/// read as JavaScript's `Number` would.
async fn list_calls(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let filter = |name: &str| {
        query.get(name).map(|value| autopilot_contracts::js::trim(value).to_string()).filter(|value| !value.is_empty())
    };
    let limit = query.get("limit").filter(|value| !value.is_empty()).map(|value| autopilot_contracts::schema::js_string_to_number(value));
    let calls =
        mcp_access::list_mcp_calls(&state.db, filter("clientId").as_deref(), filter("projectId").as_deref(), limit).await?;
    Ok(ok(&json!({ "calls": calls })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mcp", get(describe))
        .route("/api/mcp/clients", get(list_clients).post(create_client))
        .route("/api/mcp/clients/{id}/revoke", post(revoke_client))
        .route("/api/mcp/clients/{id}/rotate", post(rotate_client))
        .route("/api/mcp/clients/{id}/grants/{project_id}", put(set_grant).delete(revoke_grant))
        .route("/api/mcp/calls", get(list_calls))
}
