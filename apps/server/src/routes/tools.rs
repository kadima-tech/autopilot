//! Shared tool management. Port of `apps/api/src/tool-routes.ts`.
//!
//! The routes are project-editor shaped: the library is install-wide, while a
//! read includes this project's secret availability and grants. Definitions
//! and grants never return a secret value; only a ref and a boolean.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post, put};
use axum::Router;
use serde_json::{json, Value};

use autopilot_contracts::tools::{ToolDefinitionInput, ToolDefinitionUpdate, ToolGrantInput, TOOL_ROLES};

use crate::domain::tools;
use crate::http::{ok, refused, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

type Params = HashMap<String, String>;

/// `?projectId=`, trimmed; absent or blank is no project.
fn project_id_from(query: &Params) -> Option<String> {
    query.get("projectId").map(|value| autopilot_contracts::js::trim(value).to_string()).filter(|value| !value.is_empty())
}

/// The body as the contract reads it (`req.body ?? {}`), or the first issue as a 400.
fn parse<T: autopilot_contracts::Contract>(body: &Value) -> Result<T, ApiError> {
    autopilot_contracts::parse_or_empty(Some(body)).map_err(|err| ApiError::bad_request(err.message()))
}

async fn list(State(state): State<AppState>, Query(query): Query<Params>) -> ApiResult {
    Ok(ok(&json!({ "tools": tools::list_tool_definitions(&state.db, project_id_from(&query)).await? })))
}

async fn roles() -> axum::response::Response {
    ok(&json!({ "roles": TOOL_ROLES }))
}

async fn secrets(State(state): State<AppState>, Query(query): Query<Params>) -> ApiResult {
    let refs = tools::tool_secret_refs(&state.db, project_id_from(&query).as_deref()).await?;
    Ok(ok(&json!({ "refs": refs })))
}

async fn effective(State(state): State<AppState>, Query(query): Query<Params>) -> ApiResult {
    let Some(project_id) = project_id_from(&query) else { return Err(ApiError::bad_request("projectId is required")) };
    let role = query.get("role").cloned().unwrap_or_default();
    if !TOOL_ROLES.contains(&role.as_str()) {
        return Err(ApiError::bad_request(format!("Unknown agent role \"{role}\"")));
    }
    Ok(ok(&json!({ "grants": tools::effective_tool_grants(&state.db, &project_id, &role).await? })))
}

async fn create(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let input: ToolDefinitionInput = parse(&body)?;
    let tool = tools::create_tool_definition(&state.db, &input).await.map_err(|err| refused(&err))?;
    Ok(ok(&json!({ "ok": true, "tool": tool })))
}

async fn tool_exists(state: &AppState, id: &str) -> Result<(), ApiError> {
    match tools::load_tool_definition_row(&state.db, id).await? {
        Some(_) => Ok(()),
        None => Err(ApiError::not_found("Unknown tool definition.")),
    }
}

async fn update(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let patch: ToolDefinitionUpdate = parse(&body)?;
    tool_exists(&state, &id).await?;
    let result = tools::update_tool_definition(&state.db, &id, &patch).await.map_err(|err| refused(&err))?;
    let mut answer = serde_json::to_value(result).map_err(anyhow::Error::from)?;
    answer["ok"] = json!(true);
    Ok(ok(&answer))
}

async fn grant(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let input: ToolGrantInput = parse(&body)?;
    tool_exists(&state, &id).await?;
    let grant = tools::set_tool_grant(&state.db, &id, &input).await.map_err(|err| refused(&err))?;
    Ok(ok(&json!({ "ok": true, "grant": grant })))
}

async fn revoke(State(state): State<AppState>, Path((id, grant_id)): Path<(String, String)>) -> ApiResult {
    if !tools::grant_exists(&state.db, &id, &grant_id).await? {
        return Err(ApiError::not_found("Unknown tool grant."));
    }
    let grant = tools::revoke_tool_grant(&state.db, &grant_id).await.map_err(|err| refused(&err))?;
    Ok(ok(&json!({ "ok": true, "grant": grant })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/tools", get(list).post(create))
        .route("/api/tools/roles", get(roles))
        .route("/api/tools/secrets", get(secrets))
        .route("/api/tools/effective", get(effective))
        .route("/api/tools/{id}", put(update))
        .route("/api/tools/{id}/grants", post(grant))
        .route("/api/tools/{id}/grants/{grant_id}", delete(revoke))
}
