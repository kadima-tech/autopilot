//! The run-scoped agent tools (`/api/agent/tools/*`), called by a harness
//! with the bearer token minted for its lease (or `token` in the body). Port
//! of the routes in `apps/api/src/routes.ts`; the memory tool is in
//! `routes/memory.rs`.
//!
//! The pull-request tools (`open-change` and its aliases, and those names on
//! `POST /api/agent/tools`) ask the forge plugin for the provider, through
//! the plugin host.
//!
//! `desktop/:op` and every investigation operation but `status` go through
//! the worker hub: targets read its live connections, the rest run on a
//! worker or hold watches in memory.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use autopilot_contracts::credential_files::CREDENTIAL_FILE_TOOL;
use autopilot_contracts::js;
use serde_json::{json, Map, Value};

use crate::domain::agent_tools::{self, tool_body, ImageInput, ToolAnswer};
use crate::domain::investigate::Investigate;
use crate::domain::tool_approvals;
use crate::domain::virtual_desktop::{desktop_tool, DesktopCaller};
use crate::http::{json_response, ApiResult, JsonBody};
use crate::state::AppState;

/// The body as `(req.body ?? {})` reads it.
pub(super) fn object(body: Value) -> Map<String, Value> {
    match body {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The token of an `Authorization: Bearer …` header.
pub(super) fn bearer(headers: &HeaderMap) -> Option<String> {
    let header = headers.get("authorization").and_then(|value| value.to_str().ok())?;
    header.strip_prefix("Bearer ").map(|token| js::trim(token).to_string())
}

/// The run token: a bearer header, or `token` in the body for simple clients.
pub(super) fn run_token(headers: &HeaderMap, body: &Map<String, Value>) -> String {
    bearer(headers).unwrap_or_else(|| body.get("token").and_then(Value::as_str).map(|token| js::trim(token).to_string()).unwrap_or_default())
}

/// `toolResultStatus`: a refusal naming the token is a 401, any other a 400.
fn answer(result: anyhow::Result<ToolAnswer>) -> ApiResult {
    let answer = result?;
    let status = match &answer {
        Ok(_) => StatusCode::OK,
        Err(refusal) if refusal.error.to_lowercase().contains("token") => StatusCode::UNAUTHORIZED,
        Err(_) => StatusCode::BAD_REQUEST,
    };
    Ok(json_response(status, &tool_body(&answer)))
}

async fn status(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = object(body);
    answer(agent_tools::workstream_status(&state.db, &run_token(&headers, &body)).await)
}

async fn repo_switch(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = object(body);
    answer(agent_tools::switch_repo(&state.db, &run_token(&headers, &body), &body).await)
}

async fn release(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = object(body);
    answer(crate::domain::releases::report(&state.db, &state.plugin_host, &run_token(&headers, &body), &body).await)
}

async fn playbook(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = object(body);
    answer(agent_tools::record_playbook(&state.db, &run_token(&headers, &body), &body).await)
}

async fn publish_image(state: &AppState, headers: &HeaderMap, body: &Map<String, Value>) -> ApiResult {
    let token = run_token(headers, body);
    let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_string);
    if let Some(reason) = text("unavailable") {
        return answer(agent_tools::report_image_unavailable(&state.db, &token, &reason).await);
    }
    let input = ImageInput { name: text("name"), mime_type: text("mimeType"), data: text("data"), caption: text("caption"), source: text("source") };
    answer(agent_tools::attach_image(&state.db, &state.config.data_dir, &token, &input).await)
}

async fn image(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    publish_image(&state, &headers, &object(body)).await
}

async fn access(state: &AppState, headers: &HeaderMap, op: &str, mut body: Map<String, Value>, approval_id: Option<String>) -> ApiResult {
    if let Some(id) = approval_id {
        body.insert("approvalId".into(), json!(id));
    }
    answer(agent_tools::access_tool(&state.db, &run_token(headers, &body), op, &body).await)
}

async fn access_propose(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    access(&state, &headers, "propose", object(body), None).await
}

async fn access_read(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    access(&state, &headers, "read", object(body), None).await
}

async fn access_write(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    access(&state, &headers, "write", object(body), None).await
}

async fn access_write_status(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    access(&state, &headers, "write-status", object(body), Some(id)).await
}

async fn access_write_authorize(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    access(&state, &headers, "write-authorize", object(body), Some(id)).await
}

async fn access_write_complete(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    access(&state, &headers, "write-complete", object(body), Some(id)).await
}

async fn discovery(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = if body.is_null() { Value::Object(Map::new()) } else { body };
    let token = run_token(&headers, body.as_object().unwrap_or(&Map::new()));
    answer(agent_tools::record_discovery_tool(&state.db, &token, &body).await)
}

async fn discovery_status(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = object(body);
    answer(agent_tools::discovery_access_status(&state.db, &run_token(&headers, &body), body.get("approvalId")).await)
}

/// `autopilot investigate <op>`: `status` reads rows; the rest run on a worker
/// or hold watches open through the worker hub.
async fn investigate(State(state): State<AppState>, Path(op): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    let body = object(body);
    let token = run_token(&headers, &body);
    if op == "status" {
        return answer(agent_tools::investigate_status(&state.db, &token, body.get("approvalId")).await).unwrap_or_else(IntoResponse::into_response);
    }
    let result = async {
        let run = match agent_tools::tool_run(&state.db, &token, "The run has already finished", Some("investigate")).await? {
            Ok(run) => run,
            Err(refusal) => return anyhow::Ok(Err(refusal)),
        };
        Investigate { db: &state.db, hub: &state.hub }.tool(&run, &op, &body).await
    };
    answer(result.await).unwrap_or_else(IntoResponse::into_response)
}

/// `autopilot credential write|wait`: ask for one credential file write, read
/// where it stands, and perform it once approved, through the worker hub.
/// Only the run token's own refusals are a 401: a credential's name often
/// says "token", so the rest are a 400 whatever they say.
async fn credential_file(state: &AppState, headers: &HeaderMap, op: &str, body: Map<String, Value>, approval_id: Option<String>) -> ApiResult {
    use crate::domain::credential_files;
    let finished = "The run has already finished; nothing was written";
    let run = match agent_tools::tool_run(&state.db, &run_token(headers, &body), finished, Some(CREDENTIAL_FILE_TOOL)).await? {
        Ok(run) => run,
        Err(refusal) => return answer(Ok(Err(refusal))),
    };
    let approval_id = approval_id.unwrap_or_default();
    let result = match op {
        "status" => credential_files::status(&state.db, &run, &approval_id).await?,
        "write" => credential_files::write(&state.db, &state.hub, &run, &approval_id).await?,
        _ => credential_files::request(&state.db, &run, &body).await?,
    };
    let status = if result.is_ok() { StatusCode::OK } else { StatusCode::BAD_REQUEST };
    Ok(json_response(status, &tool_body(&result)))
}

async fn credential_file_request(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    credential_file(&state, &headers, "request", object(body), None).await
}

async fn credential_file_status(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    credential_file(&state, &headers, "status", object(body), Some(id)).await
}

async fn credential_file_write(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    credential_file(&state, &headers, "write", object(body), Some(id)).await
}

/// `autopilot desktop <op>`: the run's virtual desktop, through the worker hub that holds its computer's socket.
async fn desktop(State(state): State<AppState>, Path(op): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    let body = object(body);
    let result = async {
        let finished = "The run has already finished; its virtual desktop was deleted with it";
        let run = match agent_tools::tool_run(&state.db, &run_token(&headers, &body), finished, Some("desktop")).await? {
            Ok(run) => run,
            Err(refusal) => return anyhow::Ok(Err(refusal)),
        };
        let caller = DesktopCaller { project_id: &run.project_id, run_id: &run.run_id, runtime_id: run.runtime_id.as_deref() };
        Ok(desktop_tool(&state.db, &state.hub, caller, &op, &body).await?)
    };
    answer(result.await).unwrap_or_else(IntoResponse::into_response)
}

/// A worker renews its lease's forge git credential, sealed to the leased
/// runtime's key, through the forge plugin.
async fn forge_access(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    let body = object(body);
    let answer = crate::domain::forge_workspace::forge_access_for_run(&state.db, &state.plugin_host, &run_token(&headers, &body)).await;
    match answer {
        Ok(Ok(access)) => json_response(StatusCode::OK, &json!({ "ok": true, "access": access })),
        Ok(Err(error)) => {
            let status = if error.to_lowercase().contains("token") { StatusCode::UNAUTHORIZED } else { StatusCode::CONFLICT };
            json_response(status, &json!({ "ok": false, "error": error }))
        }
        Err(err) => crate::http::ApiError::from(err).into_response(),
    }
}

/// One dispatcher for clients that model tools as a name and arguments.
async fn dispatch(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    let body = object(body);
    let name = autopilot_contracts::js::to_string(body.get("tool").filter(|tool| !tool.is_null()).or_else(|| body.get("name")))
        .unwrap_or_else(|| "open_pull_request".into());
    if ["publish_image", "attach_image", "add_image", "screenshot"].contains(&name.as_str()) {
        return publish_image(&state, &headers, &body).await.unwrap_or_else(IntoResponse::into_response);
    }
    if !["open_pull_request", "open_change", "open_pr", "create_pull_request"].contains(&name.as_str()) {
        return json_response(StatusCode::BAD_REQUEST, &json!({ "ok": false, "error": format!("Unknown tool: {name}") }));
    }
    request_open_change(&state, &headers, &body).await.unwrap_or_else(IntoResponse::into_response)
}

/// `requestOpenChange`: the agent's pull-request request, recorded for the completion.
async fn request_open_change(state: &AppState, headers: &HeaderMap, body: &Map<String, Value>) -> ApiResult {
    let reach = crate::domain::hosted_commands::Reach { db: &state.db, data_dir: &state.config.data_dir, host: &state.plugin_host, hub: Some(&state.hub) };
    let input = crate::domain::workstream_lifecycle::ChangeRequestInput::from_body(body);
    let answer = crate::domain::workstream_lifecycle::request_change(&reach, &run_token(headers, body), input).await?;
    answer_command(answer)
}

/// A `CommandResult` with `toolResultStatus`.
fn answer_command(answer: Result<Value, String>) -> ApiResult {
    Ok(match answer {
        Ok(result) => json_response(StatusCode::OK, &json!({ "ok": true, "result": result })),
        Err(error) => {
            let status = if error.to_lowercase().contains("token") { StatusCode::UNAUTHORIZED } else { StatusCode::BAD_REQUEST };
            json_response(status, &json!({ "ok": false, "error": error }))
        }
    })
}

/// `open-change` and its aliases.
async fn open_change(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    request_open_change(&state, &headers, &object(body)).await.unwrap_or_else(IntoResponse::into_response)
}

async fn approval(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let body = object(body);
    answer(tool_approvals::request_tool_approval(&state.db, &run_token(&headers, &body), body.get("tool"), body.get("input")).await)
}

async fn approval_status(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    answer(tool_approvals::tool_approval_status(&state.db, &run_token(&headers, &Map::new()), &id).await)
}

async fn catalog() -> ApiResult {
    Ok(crate::http::ok(&crate::domain::agent_tool_catalog::tool_catalog()))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agent/tools", get(catalog).post(dispatch))
        .route("/api/agent/tools/approval", post(approval))
        .route("/api/agent/tools/approval/{id}", get(approval_status))
        .route("/api/agent/tools/status", post(status))
        .route("/api/agent/tools/repo-switch", post(repo_switch))
        .route("/api/agent/tools/playbook", post(playbook))
        .route("/api/agent/tools/release", post(release))
        .route("/api/agent/tools/attach-image", post(image))
        .route("/api/agent/tools/image", post(image))
        .route("/api/agent/tools/screenshot", post(image))
        .route("/api/agent/tools/access/propose", post(access_propose))
        .route("/api/agent/tools/access/read", post(access_read))
        .route("/api/agent/tools/access/write", post(access_write))
        .route("/api/agent/tools/access/write/{id}/status", post(access_write_status))
        .route("/api/agent/tools/access/write/{id}/authorize", post(access_write_authorize))
        .route("/api/agent/tools/access/write/{id}/complete", post(access_write_complete))
        .route("/api/agent/tools/discovery", post(discovery))
        .route("/api/agent/tools/discovery/status", post(discovery_status))
        .route("/api/agent/tools/investigate/{op}", post(investigate))
        .route("/api/agent/tools/credential-file", post(credential_file_request))
        .route("/api/agent/tools/credential-file/{id}/status", post(credential_file_status))
        .route("/api/agent/tools/credential-file/{id}/write", post(credential_file_write))
        .route("/api/agent/tools/desktop/{op}", post(desktop))
        .route("/api/agent/tools/forge-access", post(forge_access))
        .route("/api/agent/tools/open-change", post(open_change))
        .route("/api/agent/tools/open-pull-request", post(open_change))
        .route("/api/agent/tools/open-pr", post(open_change))
        .route("/api/agent/tools/pr", post(open_change))
}
