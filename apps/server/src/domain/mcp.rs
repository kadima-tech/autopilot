//! `POST /api/mcp`, the MCP protocol for external clients, with
//! `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`: the
//! stateless JSON-RPC transport (`apps/api/src/mcp-protocol.ts`) and its
//! tools (`McpService`, `apps/api/src/domain/mcp.ts`). A client's bearer token
//! is resolved before any method runs; every tool call, refused or not, is
//! audited. `propose_work` goes through the PM's delegation ledger
//! (`planning_actions::propose_external_work`), so the project's autonomy
//! decides whether it starts.

use std::sync::LazyLock;

use anyhow::Result;
use autopilot_contracts::domain::{MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE};
use autopilot_contracts::js;
use autopilot_contracts::mcp::mcp_tools;
use autopilot_contracts::note_text::project_note_title;
use autopilot_contracts::stream::{hint, StreamHintKind};
use autopilot_contracts::views::ProjectNoteSummary;
use autopilot_contracts::workstream_presentation::ACTIVE_WORKSTREAM_STATUSES;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::db::iso;
use crate::domain::ids::new_id;
use crate::domain::mcp_access::{self, McpClient, McpRefusal};
use crate::domain::planning_actions::{self, ExternalWork, Planning};
use crate::domain::project_notes::{self, NoteFilter};
use crate::domain::tool_input::Fields;
use crate::domain::{board_start, project_tasks, project_vault, views};

const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-03-26", "2024-11-05"];
const INSTRUCTIONS: &str = "Autopilot exposes project-scoped tools to authenticated clients. Reading projects and tickets, creating notes, proposing eligible work and creating projects are separate permissions. Work proposals obey the project's existing autonomy: Delegate may start through the normal gate; Review and Board leave a human approval. This server is not a database and not the GitHub integration.";

static MCP_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"apmcp_[A-Za-z0-9_-]+").unwrap());
static BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Bearer\s+\S+").unwrap());
static SECRET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(token|secret|api[_-]?key)\s*[:=]\s*\S+").unwrap());

/// A secret reaching a message by accident is redacted at the boundary (`redactMcpText`).
pub fn redact_mcp_text(value: &str) -> String {
    let text = MCP_TOKEN.replace_all(value, "[redacted MCP token]");
    let text = BEARER.replace_all(&text, "Bearer [redacted]");
    SECRET.replace_all(&text, "$1=[redacted]").into_owned()
}

fn refusal(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(McpRefusal(message.into()))
}

/// One HTTP answer of the endpoint.
pub struct McpAnswer {
    pub status: u16,
    pub body: Option<Value>,
    pub challenge: bool,
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn safe_text(value: &Value, token: &str) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        other => js::stringify(other),
    };
    let text = redact_mcp_text(&text);
    if token.is_empty() {
        text
    } else {
        text.split(token).collect::<Vec<_>>().join("[redacted MCP token]")
    }
}

fn error_result(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "structuredContent": { "ok": false, "error": message }, "isError": true })
}

/// The stateless Streamable-HTTP-shaped transport: JSON-RPC over one POST, a batch or one request (`handleMcpRequest`).
pub async fn handle_mcp_request(p: &Planning<'_>, authorization: Option<&str>, body: Option<Value>) -> Result<McpAnswer> {
    let raw = js::trim(authorization.unwrap_or_default());
    let token = raw.split_once(char::is_whitespace).filter(|(scheme, rest)| scheme.eq_ignore_ascii_case("bearer") && !js::trim(rest).is_empty()).map(|(_, rest)| js::trim(rest));
    let Some(token) = token else {
        return Ok(McpAnswer {
            status: 401,
            challenge: true,
            body: Some(rpc_error(Value::Null, -32001, "Authentication required: send an MCP client token as Authorization: Bearer <token>.")),
        });
    };
    let Some(client) = mcp_access::authenticate_mcp_token(p.db(), token).await? else {
        return Ok(McpAnswer { status: 401, challenge: true, body: Some(rpc_error(Value::Null, -32001, "This MCP client token is invalid or has been revoked.")) });
    };
    let Some(body) = body else { return Ok(McpAnswer { status: 400, challenge: false, body: Some(rpc_error(Value::Null, -32700, "Parse error.")) }) };
    let batch = body.is_array();
    let requests = match body {
        Value::Array(items) => items,
        other => vec![other],
    };
    if requests.is_empty() {
        return Ok(McpAnswer { status: 400, challenge: false, body: Some(rpc_error(Value::Null, -32600, "Invalid Request: empty batch.")) });
    }
    let mut responses = Vec::new();
    for request in &requests {
        let Some(request) = request.as_object() else {
            responses.push(rpc_error(Value::Null, -32600, "Invalid Request."));
            continue;
        };
        let notification = !request.contains_key("id");
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str).unwrap_or_default();
        if method.is_empty() {
            responses.push(rpc_error(id, -32600, "Invalid Request: method is required."));
            continue;
        }
        let outcome = run_method(p, &client, method, request.get("params"), token).await;
        if notification {
            continue;
        }
        responses.push(match outcome {
            Ok(Method::Result(result)) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Ok(Method::NotFound) => rpc_error(id, -32601, &safe_text(&json!(format!("Method not found: {method}")), token)),
            Err(err) => json!({ "jsonrpc": "2.0", "id": id, "result": error_result(safe_text(&json!(err.to_string()), token)) }),
        });
    }
    if responses.is_empty() {
        return Ok(McpAnswer { status: 202, challenge: false, body: None });
    }
    let body = if batch { Value::Array(responses) } else { responses.remove(0) };
    Ok(McpAnswer { status: 200, challenge: false, body: Some(body) })
}

enum Method {
    Result(Value),
    NotFound,
}

async fn run_method(p: &Planning<'_>, client: &McpClient, method: &str, params: Option<&Value>, token: &str) -> Result<Method> {
    Ok(Method::Result(match method {
        "initialize" => {
            let requested = params.and_then(|params| params.get("protocolVersion")).and_then(Value::as_str).unwrap_or_default();
            let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) { requested } else { SUPPORTED_PROTOCOL_VERSIONS[0] };
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "autopilot", "version": "0.1.0" },
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "notifications/initialized" | "notifications/cancelled" => Value::Null,
        "tools/list" => {
            let tools: Vec<Value> = mcp_tools()
                .as_array()
                .into_iter()
                .flatten()
                .map(|tool| {
                    json!({
                        "name": tool["name"], "title": tool["title"], "description": tool["description"],
                        "inputSchema": tool["inputSchema"], "annotations": tool["annotations"],
                        "_meta": { "autopilot": { "requiredScopes": tool["requiredScopes"] } },
                    })
                })
                .collect();
            json!({ "tools": tools })
        }
        "tools/call" => {
            let name = params.and_then(|params| params.get("name")).and_then(Value::as_str).unwrap_or_default();
            if name.is_empty() {
                return Err(refusal("tools/call requires a tool name."));
            }
            let input = params.and_then(|params| params.get("arguments")).filter(|arguments| arguments.is_object() || arguments.is_array()).cloned().unwrap_or_else(|| json!({}));
            let payload = call(p, client, name, &input).await.map_err(|err| refusal(safe_text(&json!(err.to_string()), token)))?;
            json!({ "content": [{ "type": "text", "text": safe_text(&payload, token) }], "structuredContent": payload, "isError": false })
        }
        _ => return Ok(Method::NotFound),
    }))
}

/* The tools */

fn request_key_of(input: &Value) -> Option<String> {
    input.get("requestKey").and_then(Value::as_str).map(|key| js::truncate(key, 200))
}

async fn project_for_call(p: &Planning<'_>, name: &str, input: &Value) -> Result<Option<String>> {
    Ok(match name {
        "list_projects" | "create_project" => None,
        "read_ticket" | "propose_work" => match input.get("taskId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            Some(task) => sqlx::query_scalar("select project_id from project_tasks where id = $1").bind(task).fetch_optional(p.db()).await?,
            None => None,
        },
        _ => input.get("projectId").and_then(Value::as_str).map(str::to_string),
    })
}

fn audit_detail(name: &str, result: &Value) -> Value {
    let count = |key: &str| result.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    let at = |pointer: &str| result.pointer(pointer).cloned().unwrap_or(Value::Null);
    match name {
        "list_projects" => json!({ "count": count("projects") }),
        "read_project" | "list_tickets" => {
            let project = match result.get("projectId").filter(|id| !id.is_null()) {
                Some(id) => id.clone(),
                None => at("/project/id"),
            };
            let mut detail = Map::new();
            detail.insert("projectId".into(), project);
            if result.get("tickets").is_some_and(Value::is_array) {
                detail.insert("count".into(), json!(count("tickets")));
            }
            Value::Object(detail)
        }
        "read_ticket" => json!({ "taskId": at("/task/id"), "projectId": at("/task/projectId") }),
        "list_notes" => json!({ "projectId": at("/projectId"), "count": count("notes") }),
        "read_note" => json!({ "projectId": at("/note/projectId"), "noteId": at("/note/id") }),
        "create_note" => json!({ "projectId": at("/projectId"), "noteId": at("/note/id"), "existed": result.get("existed") == Some(&Value::Bool(true)) }),
        "create_project" => json!({ "projectId": at("/projectId"), "name": at("/name"), "repositories": result.get("repositoryCount").cloned().unwrap_or(json!(0)) }),
        "propose_work" => json!({ "taskId": at("/taskId"), "actionId": at("/actionId"), "status": at("/status") }),
        _ => json!({}),
    }
}

/// One authenticated call, audited before the answer (`McpService.call`).
async fn call(p: &Planning<'_>, client: &McpClient, name: &str, input: &Value) -> Result<Value> {
    let db = p.db();
    let known = mcp_tools().as_array().is_some_and(|tools| tools.iter().any(|tool| tool["name"] == name));
    if !known {
        mcp_access::record_mcp_call(db, client, None, "unknown", None, "refused", json!({ "error": "Unknown tool." })).await;
        return Err(refusal("Unknown tool."));
    }
    let request_key = request_key_of(input);
    let mut project_id = None;
    let outcome = async {
        project_id = project_for_call(p, name, input).await?;
        dispatch(p, client, name, input).await
    }
    .await;
    match outcome {
        Ok(result) => {
            if name == "create_project" {
                project_id = result.get("projectId").and_then(Value::as_str).map(str::to_string);
            }
            mcp_access::record_mcp_call(db, client, project_id.as_deref(), name, request_key.as_deref(), "ok", audit_detail(name, &result)).await;
            Ok(result)
        }
        Err(err) => {
            let message = redact_mcp_text(&err.to_string());
            let outcome = if err.downcast_ref::<McpRefusal>().is_some() { "refused" } else { "failed" };
            mcp_access::record_mcp_call(db, client, project_id.as_deref(), name, request_key.as_deref(), outcome, json!({ "error": message })).await;
            Err(refusal(message))
        }
    }
}

/// Read a tool's arguments; a failure is refused with zod's message (`parseArgs`).
fn args<T>(tool: &str, input: &Value, read: impl FnOnce(&mut Fields<'_>) -> T) -> Result<T> {
    let mut fields = Fields::new(Some(input));
    let value = read(&mut fields);
    fields.finish().map_err(|err| refusal(format!("{tool} input is invalid: {err}")))?;
    Ok(value)
}

fn limit(fields: &mut Fields<'_>, max: i64) -> i64 {
    match fields.raw("limit") {
        None => 100,
        Some(Value::Number(number)) if number.as_i64().is_some_and(|limit| (1..=max).contains(&limit)) => number.as_i64().unwrap_or(100),
        Some(_) => {
            fields.issues.push(json!({ "code": "invalid_type", "path": ["limit"], "message": format!("Expected an integer between 1 and {max}") }));
            100
        }
    }
}

async fn dispatch(p: &Planning<'_>, client: &McpClient, name: &str, input: &Value) -> Result<Value> {
    match name {
        "list_projects" => list_projects(p, client).await,
        "read_project" => {
            let project = args(name, input, |f| f.text("projectId", true, 1, 120, false).unwrap_or_default())?;
            read_project(p, client, &project).await
        }
        "list_tickets" => {
            let (project, status, limit) = args(name, input, |f| (f.text("projectId", true, 1, 120, false).unwrap_or_default(), f.text("status", true, 0, 40, true), limit(f, 200)))?;
            mcp_access::require_mcp_scope(p.db(), &client.id, &project, "ticket:read").await?;
            let tickets = project_tasks::list_project_task_views(p.db(), std::slice::from_ref(&project)).await?;
            let tickets: Vec<Value> = tickets
                .iter()
                .filter(|task| status.as_deref().is_none_or(|status| status.is_empty() || task["status"] == status))
                .take(limit as usize)
                .map(ticket_summary)
                .collect();
            Ok(json!({ "projectId": project, "tickets": tickets }))
        }
        "read_ticket" => {
            let task_id = args(name, input, |f| f.text("taskId", true, 1, 120, false).unwrap_or_default())?;
            let task = project_tasks::get_project_task_view(p.db(), &task_id).await?.ok_or_else(|| refusal("Unknown ticket."))?;
            mcp_access::require_mcp_scope(p.db(), &client.id, task["projectId"].as_str().unwrap_or_default(), "ticket:read").await?;
            Ok(json!({ "task": task }))
        }
        "list_notes" => {
            let (project, limit, flags) = args(name, input, |f| (f.text("projectId", true, 1, 120, false).unwrap_or_default(), limit(f, 200), note_flags(f)))?;
            list_notes(p, client, &project, limit, flags).await
        }
        "read_note" => {
            let (project, note, flags) =
                args(name, input, |f| (f.text("projectId", true, 1, 120, false).unwrap_or_default(), f.text("noteId", true, 1, 120, false).unwrap_or_default(), note_flags(f)))?;
            read_note(p, client, &project, &note, flags).await
        }
        "create_note" => {
            let (project, title, body, key) = args(name, input, |f| {
                (
                    f.text("projectId", true, 1, 120, false).unwrap_or_default(),
                    f.text_or("title", false, 0, MAX_PROJECT_NOTE_TITLE, ""),
                    f.text("body", false, 0, MAX_PROJECT_NOTE_BODY, false).unwrap_or_default(),
                    f.text("requestKey", true, 1, 200, false).unwrap_or_default(),
                )
            })?;
            create_note(p, client, &project, &title, &body, &key).await
        }
        "propose_work" => {
            let (task, objective, risk, reason, key) = args(name, input, |f| {
                let risk = match f.raw("risk").and_then(Value::as_str) {
                    None => Some("low"),
                    Some(risk) => ["low", "medium", "high", "critical"].into_iter().find(|known| *known == risk),
                };
                if risk.is_none() {
                    f.issues.push(json!({ "code": "invalid_value", "values": ["low", "medium", "high", "critical"], "path": ["risk"], "message": "Invalid option: expected one of \"low\"|\"medium\"|\"high\"|\"critical\"" }));
                }
                (
                    f.text("taskId", true, 1, 120, false).unwrap_or_default(),
                    f.text("objective", true, 0, 30000, true),
                    risk.unwrap_or("low"),
                    f.text_or("reason", true, 1, 2000, "External MCP client requested this work."),
                    f.text("requestKey", true, 1, 200, false).unwrap_or_default(),
                )
            })?;
            propose_work(p, client, &task, objective.as_deref(), risk, &reason, &key).await
        }
        "create_project" => create_project(p, client, input).await,
        _ => Err(refusal("Unknown tool.")),
    }
}

fn ticket_summary(task: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "projectId", "title", "status", "kind", "needsDesign", "externalIdentifier", "externalUrl", "progress", "updatedAt"] {
        if let Some(value) = task.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    Value::Object(out)
}

async fn list_projects(p: &Planning<'_>, client: &McpClient) -> Result<Value> {
    let rows: Vec<(String, Option<String>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "select p.id, p.name, p.slug, p.description, p.stage from mcp_grants g join projects p on p.id = g.project_id
          where g.client_id = $1 and g.revoked_at is null and g.scopes ? 'project:read'
          order by p.sort_order asc, p.created_at asc, p.id asc",
    )
    .bind(&client.id)
    .fetch_all(p.db())
    .await?;
    let projects: Vec<Value> = rows
        .into_iter()
        .map(|(id, name, slug, description, stage)| {
            json!({ "id": id, "name": name.unwrap_or_default(), "slug": slug.unwrap_or_default(), "description": description.unwrap_or_default(), "stage": stage.unwrap_or_else(|| "active".into()) })
        })
        .collect();
    Ok(json!({ "projects": projects }))
}

async fn read_project(p: &Planning<'_>, client: &McpClient, project_id: &str) -> Result<Value> {
    let db = p.db();
    mcp_access::require_mcp_scope(db, &client.id, project_id, "project:read").await?;
    let project = views::load_project_view(db, project_id).await?.ok_or_else(|| refusal("Unknown project."))?;
    let project = serde_json::to_value(project)?;
    let tasks = project_tasks::list_project_task_views(db, &[project_id.to_string()]).await?;
    let statuses: Vec<&str> = ACTIVE_WORKSTREAM_STATUSES.to_vec();
    let workstreams = sqlx::query(
        "select id, title, status, project_task_id, updated_at from workstreams
          where project_id = $1 and archived = false and status = any($2::text[]) order by updated_at desc, id desc limit 50",
    )
    .bind(project_id)
    .bind(&statuses)
    .fetch_all(db)
    .await?;
    let pending = sqlx::query(
        "select a.id, a.action, a.reason, a.created_at, a.actor_name from planning_actions a join planning_conversations c on c.id = a.conversation_id
          where c.project_id = $1 and a.status = 'pending' order by a.created_at desc, a.id desc limit 20",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let repositories: Vec<Value> = project["repositories"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|repo| json!({ "id": repo["id"], "name": repo["name"], "defaultBranch": repo["defaultBranch"], "provider": repo["provider"] }))
        .collect();
    let mut active = Vec::new();
    for row in &workstreams {
        active.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "title": row.try_get::<Option<String>, _>("title")?.unwrap_or_default(),
            "status": row.try_get::<Option<String>, _>("status")?.unwrap_or_default(),
            "projectTaskId": row.try_get::<Option<String>, _>("project_task_id")?,
            "updatedAt": iso(row.try_get("updated_at")?),
        }));
    }
    let mut proposals = Vec::new();
    for row in &pending {
        proposals.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "action": row.try_get::<Option<Value>, _>("action")?.map(|action| crate::db::stored_json(&action)),
            "reason": row.try_get::<Option<String>, _>("reason")?.unwrap_or_default(),
            "requestedBy": row.try_get::<Option<String>, _>("actor_name")?,
            "createdAt": iso(row.try_get("created_at")?),
        }));
    }
    Ok(json!({
        "projectId": project["id"],
        "project": {
            "id": project["id"], "name": project["name"], "slug": project["slug"], "description": project["description"],
            "stage": project["stage"], "organization": project["organization"], "repositories": repositories,
        },
        "ticketCount": tasks.len(),
        "tickets": tasks.iter().take(100).map(ticket_summary).collect::<Vec<_>>(),
        "activeWorkstreams": active,
        "pendingProposals": proposals,
    }))
}

#[derive(Clone, Copy)]
struct NoteFlags {
    promoted: bool,
    dismissed: bool,
}

fn note_flags(fields: &mut Fields<'_>) -> NoteFlags {
    NoteFlags { promoted: fields.flag("includePromoted", false), dismissed: fields.flag("includeDismissed", false) }
}

/// Promotion archives a note, so an archived note with a promotion time is still promoted (`noteGroup`).
fn note_group(note: &ProjectNoteSummary) -> &'static str {
    match note.status.as_str() {
        "raw" | "shaping" => "open",
        "dismissed" => "dismissed",
        "promoted" => "promoted",
        "archived" if note.promoted_at.is_some() => "promoted",
        _ => "hidden",
    }
}

fn note_visible(note: &ProjectNoteSummary, flags: NoteFlags) -> bool {
    match note_group(note) {
        "open" => true,
        "promoted" => flags.promoted,
        "dismissed" => flags.dismissed,
        _ => false,
    }
}

fn note_summary(note: &ProjectNoteSummary) -> Map<String, Value> {
    let group = note_group(note);
    let mut out = Map::new();
    out.insert("id".into(), json!(note.id));
    out.insert("projectId".into(), json!(note.project_id));
    out.insert("title".into(), json!(note.title));
    out.insert("status".into(), if group == "promoted" { json!("promoted") } else { json!(note.status) });
    out.insert("excerpt".into(), json!(note.excerpt));
    out.insert("updatedAt".into(), json!(note.updated_at));
    if group == "promoted" {
        out.insert("producedTickets".into(), json!(note.produced_tickets));
    }
    if group == "dismissed" {
        out.insert("dismissedAt".into(), json!(note.dismissed_at));
        out.insert("dismissedReason".into(), json!(note.dismissed_reason));
    }
    out
}

async fn list_notes(p: &Planning<'_>, client: &McpClient, project_id: &str, limit: i64, flags: NoteFlags) -> Result<Value> {
    let db = p.db();
    mcp_access::require_mcp_scope(db, &client.id, project_id, "note:read").await?;
    if !crate::domain::projects::exists(db, project_id).await? {
        return Err(refusal("Unknown project."));
    }
    let all = project_notes::list(db, project_id, &NoteFilter { include_archived: true, include_dismissed: true, ..NoteFilter::default() }).await?;
    let notes: Vec<Value> = all.iter().filter(|note| note_visible(note, flags)).take(limit as usize).map(|note| Value::Object(note_summary(note))).collect();
    Ok(json!({ "projectId": project_id, "notes": notes }))
}

async fn read_note(p: &Planning<'_>, client: &McpClient, project_id: &str, note_id: &str, flags: NoteFlags) -> Result<Value> {
    let db = p.db();
    mcp_access::require_mcp_scope(db, &client.id, project_id, "note:read").await?;
    let note = project_notes::detail(db, project_id, note_id).await?.ok_or_else(|| refusal("Unknown note."))?;
    if !note_visible(&note.summary, flags) {
        return Err(refusal(match note_group(&note.summary) {
            "promoted" => "That note was promoted. Set includePromoted to read it.",
            "dismissed" => "That note was dismissed. Set includeDismissed to read it.",
            _ => "Unknown note.",
        }));
    }
    let mut view = note_summary(&note.summary);
    view.insert("body".into(), json!(note.body));
    view.insert("createdAt".into(), json!(note.summary.created_at));
    view.insert("createdBy".into(), json!(note.created_by));
    Ok(json!({ "note": view }))
}

async fn create_note(p: &Planning<'_>, client: &McpClient, project_id: &str, title: &str, body: &str, request_key: &str) -> Result<Value> {
    let db = p.db();
    mcp_access::require_mcp_scope(db, &client.id, project_id, "note:create").await?;
    if js::trim(title).is_empty() && js::trim(body).is_empty() {
        return Err(refusal("Add a title or some text before saving a note."));
    }
    let project_name: Option<String> = sqlx::query_scalar("select name from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let Some(project_name) = project_name else { return Err(refusal("Unknown project.")) };
    let digest = Sha256::digest(format!("{}\u{0}{request_key}\u{0}{project_id}", client.id).as_bytes());
    let origin_key = format!("mcpnote:{}", digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    let inserted: Option<String> = sqlx::query_scalar(
        "insert into project_notes (id, project_id, title, body, status, captured_via, created_by, updated_by, origin_key)
         values ($1,$2,$3,$4,'raw','mcp',$5,$5,$6)
         on conflict (origin_key) where origin_key is not null do nothing returning id",
    )
    .bind(new_id("pnote"))
    .bind(project_id)
    .bind(project_note_title(Some(&json!(title)), Some(&json!(body))))
    .bind(body)
    .bind(format!("mcp:{}", client.id))
    .bind(&origin_key)
    .fetch_optional(db)
    .await?;
    let stored: Option<String> = sqlx::query_scalar("select id from project_notes where origin_key = $1").bind(&origin_key).fetch_optional(db).await?;
    let stored = stored.ok_or_else(|| anyhow::anyhow!("The note was written but could not be read back."))?;
    let note = project_notes::detail(db, project_id, &stored).await?.ok_or_else(|| anyhow::anyhow!("The note was written but could not be read back."))?;
    let existed = inserted.is_none();
    if !existed {
        let mut fields = Map::new();
        fields.insert("projectId".into(), json!(project_id));
        crate::stream::publish(&mut *db.acquire().await?, &hint(StreamHintKind::Notes, fields)).await?;
    }
    let message = if existed {
        format!("That request already filed note {}; nothing new was created.", note.summary.id)
    } else {
        format!("Filed one note in {project_name} ({}).", note.summary.id)
    };
    Ok(json!({ "ok": true, "projectId": project_id, "projectName": project_name, "existed": existed, "note": note, "message": message }))
}

#[allow(clippy::too_many_arguments)]
async fn propose_work(p: &Planning<'_>, client: &McpClient, task_id: &str, objective: Option<&str>, risk: &str, reason: &str, request_key: &str) -> Result<Value> {
    let db = p.db();
    let task = project_tasks::get_project_task_view(db, task_id).await?.ok_or_else(|| refusal("Unknown ticket."))?;
    let project_id = task["projectId"].as_str().unwrap_or_default().to_string();
    mcp_access::require_mcp_scope(db, &client.id, &project_id, "work:propose").await?;
    let objective = match objective {
        Some(objective) => objective.to_string(),
        None => task["objective"].as_str().unwrap_or_default().to_string(),
    };
    let objective = js::trim(&objective).to_string();
    if objective.is_empty() {
        return Err(refusal("This ticket has no objective. Provide an objective for this run."));
    }
    let id = task["id"].as_str().unwrap_or_default().to_string();
    let work = ExternalWork { project_id: &project_id, client_id: &client.id, client_name: &client.name, task_id: &id, objective: &objective, risk, reason, request_key };
    let result = planning_actions::propose_external_work(p, &work).await?;
    if result["status"] == "failed" {
        return Err(refusal(redact_mcp_text(result["message"].as_str().unwrap_or_default())));
    }
    Ok(json!({ "ok": true, "taskId": id, "actionId": result["actionId"], "status": result["status"], "outcome": result["outcome"], "message": result["message"] }))
}

/// A project made through `project.create`, granted to the client with the scopes of the grant that allowed it (`createProject`).
async fn create_project(p: &Planning<'_>, client: &McpClient, input: &Value) -> Result<Value> {
    let db = p.db();
    let (name, description) = args("create_project", input, |f| {
        let name = f.text("name", true, 1, 120, false).unwrap_or_default();
        let description = f.text_or("description", true, 0, 2000, "");
        (name, description)
    })?;
    let repository = match input.get("repository") {
        None => None,
        Some(repository) => Some(args("create_project", repository, |f| {
            let mut out = Map::new();
            out.insert("remoteUrl".into(), json!(f.text("remoteUrl", true, 1, 500, false).unwrap_or_default()));
            if let Some(branch) = f.text("defaultBranch", true, 1, 200, true) {
                out.insert("defaultBranch".into(), json!(branch));
            }
            if let Some(name) = f.text("name", true, 1, 120, true) {
                out.insert("name".into(), json!(name));
            }
            out
        })?),
    };
    let allowing: Option<Value> = sqlx::query_scalar(
        "select g.scopes from mcp_grants g join projects p on p.id = g.project_id
          where g.client_id = $1 and g.revoked_at is null and g.scopes ? 'project:create'
          order by g.created_at asc, g.id asc limit 1",
    )
    .bind(&client.id)
    .fetch_optional(db)
    .await?;
    let Some(allowing) = allowing else {
        return Err(refusal("This MCP client does not have the project:create permission. Turn on \"Create new projects\" for it in a project's Agents tab."));
    };
    if repository.as_ref().is_some_and(|repository| project_vault::is_local_path(repository["remoteUrl"].as_str())) {
        return Err(refusal("Attach a repository by its remote URL; a path on a computer cannot be attached through MCP."));
    }
    let mut payload = Map::new();
    payload.insert("name".into(), json!(name));
    payload.insert("description".into(), json!(description));
    if let Some(repository) = repository {
        payload.insert("repository".into(), Value::Object(repository));
    }
    let actor = format!("mcp:{}", client.id);
    let created = board_start::execute_command(&p.reach, "project.create", Value::Object(payload), &actor).await?;
    if created["ok"] != Value::Bool(true) {
        return Err(refusal(redact_mcp_text(created["error"].as_str().unwrap_or("The project could not be created."))));
    }
    let project_id = js::to_string(created.pointer("/result/projectId")).unwrap_or_default();
    let project_name: Option<String> = sqlx::query_scalar("select name from projects where id = $1").bind(&project_id).fetch_optional(db).await?;
    let project_name = project_name.ok_or_else(|| anyhow::anyhow!("The project was created but could not be read back."))?;
    let grant = mcp_access::set_mcp_grant(db, &client.id, &project_id, &mcp_access::scopes_of(&allowing), &actor).await?;
    let repositories = created.pointer("/result/repositories").and_then(Value::as_array).map_or(0, Vec::len);
    Ok(json!({
        "ok": true,
        "projectId": project_id,
        "name": project_name,
        "repositoryCount": repositories,
        "scopes": grant.scopes,
        "message": format!("Created project {project_name} ({project_id})."),
    }))
}
