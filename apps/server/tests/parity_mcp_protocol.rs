//! `POST /api/mcp`, the MCP protocol and its tools, answers as the TypeScript
//! endpoint did: authentication, the JSON-RPC envelope (a batch, a
//! notification, an unknown method), every tool with its refusals, and the
//! audit rows and proposals each call leaves. Recorded from the TypeScript
//! API with the default switches
//! (`PARITY_RECORD=typescript PARITY_RECORD_GROUPS=mcp-protocol`), then held
//! to the recording with the default switches (forwarded) and with
//! `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` (answered here).

mod support;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{records_here, rows_json, Check};
use support::{start_with, Database, Server, Side};

const GROUP: &str = "mcp-protocol";

static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[a-z]+_[0-9a-f]{10}\b").unwrap());
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})").unwrap());
static MCP_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"apmcp_[A-Za-z0-9_-]+").unwrap());

fn mask(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), mask(value))).collect()),
        Value::Array(items) => Value::Array(items.iter().map(mask).collect()),
        Value::String(text) => {
            let text = MCP_TOKEN.replace_all(text, "<token>");
            let text = GENERATED.replace_all(&text, "<id>");
            json!(TIMESTAMP.replace_all(&text, "<time>"))
        }
        other => other.clone(),
    }
}

async fn seed(db: &PgPool) {
    for statement in [
        "insert into projects (id, name, slug, description) values ('proj_mcp', 'Release', 'release', 'Ship the release'), ('proj_hidden', 'Hidden', 'hidden', '')",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values
           ('ptask_mcp', 'proj_mcp', 'Write the changelog', 'All of it', 'backlog', 0, 'feature'),
           ('ptask_empty', 'proj_mcp', 'Nothing yet', '', 'backlog', 1, 'feature'),
           ('ptask_done', 'proj_mcp', 'Shipped', 'Done', 'done', 2, 'feature'),
           ('ptask_hidden', 'proj_hidden', 'Secret', 'x', 'backlog', 0, 'feature')",
        "insert into project_notes (id, project_id, title, body, status) values
           ('pnote_open', 'proj_mcp', 'Release page', 'A page per release', 'raw'),
           ('pnote_gone', 'proj_mcp', 'Old idea', 'Dropped', 'dismissed')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn rpc(server: &Server, side: Side, body: Option<&Value>, bearer: Option<&str>) -> (u16, Value) {
    let mut request = server.http.post(format!("{}/api/mcp", server.base)).header("content-type", "application/json");
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    if side == Side::TypeScript {
        request = request.header("x-autopilot-legacy", "1");
    }
    request = match body {
        Some(body) => request.body(body.to_string()),
        None => request.body("{}"),
    };
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let challenge = response.headers().get("www-authenticate").and_then(|value| value.to_str().ok()).map(str::to_string);
    let text = response.text().await.unwrap();
    let body = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) };
    (status, json!({ "body": body, "challenge": challenge }))
}

struct Steps<'a> {
    check: Check<'a>,
    db: &'a PgPool,
    token: String,
}

impl Steps<'_> {
    async fn send(&mut self, step: &str, body: Value) -> Value {
        let token = self.token.clone();
        let (status, answer) = rpc(self.check.server, self.check.side(), Some(&body), Some(&token)).await;
        self.check.observe(step, Some(mask(&body)), (status, mask(&answer)));
        answer
    }

    async fn tool(&mut self, step: &str, name: &str, arguments: Value) -> Value {
        self.send(step, json!({ "jsonrpc": "2.0", "id": step, "method": "tools/call", "params": { "name": name, "arguments": arguments } })).await
    }

    async fn rows(&mut self, step: &str) {
        let rows = json!({
            "calls": rows_json(self.db, "select client_name, project_id, tool, request_key, outcome, detail from mcp_calls order by created_at, tool, outcome").await,
            "actions": rows_json(self.db, "select a.action, a.reason, a.status, a.actor_kind, a.actor_name, c.kind as conversation_kind, c.title from planning_actions a join planning_conversations c on c.id = a.conversation_id order by a.created_at").await,
            "events": rows_json(self.db, "select chat_surface, type, payload from events where chat_surface = 'planning' order by seq").await,
            "notes": rows_json(self.db, "select project_id, title, body, captured_via, created_by from project_notes order by created_at, title").await,
            "grants": rows_json(self.db, "select g.project_id, g.scopes, g.created_by from mcp_grants g order by g.created_at").await,
        });
        self.check.observe(step, None, (200, mask(&rows)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_protocol_answers_as_recorded_with_the_typescript_endpoint() {
    mcp_answers_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_protocol_answers_as_recorded_with_the_rust_hub_and_plugin_host() {
    mcp_answers_as_recorded("rust").await;
}

async fn mcp_answers_as_recorded(side: &str) {
    if !records_here(GROUP, side) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let envs = [("AUTOPILOT_PLUGIN_HOST", side), ("AUTOPILOT_WORKER_HUB", side), ("GITHUB_TOKEN", ""), ("GH_TOKEN", ""), ("LINEAR_API_KEY", "")];
    let server = start_with(&database.data_dir(), &database.url, &envs).await;
    let db = database.pool().await;
    seed(&db).await;
    let (_, created) = server.call(Side::Rust, "POST", "/api/mcp/clients", Some(&json!({ "name": "Claude Desktop", "projectId": "proj_mcp" }))).await;
    let token = created["token"].as_str().expect("a client token").to_string();
    let client = created["client"]["id"].as_str().unwrap().to_string();
    let mut steps = Steps { check: Check::new(&server, GROUP), db: &db, token };
    script(&mut steps, &server, &client).await;
    let failures = steps.check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({side}):\n{}", failures.len(), failures.join("\n"));
}

async fn script(s: &mut Steps<'_>, server: &Server, client: &str) {
    let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } });
    let (status, answer) = rpc(s.check.server, s.check.side(), Some(&initialize), None).await;
    s.check.observe("no token", Some(initialize.clone()), (status, mask(&answer)));
    let (status, answer) = rpc(s.check.server, s.check.side(), Some(&initialize), Some("apmcp_not-a-client")).await;
    s.check.observe("an unknown token", Some(initialize.clone()), (status, mask(&answer)));

    s.send("initialize", initialize).await;
    s.send("initialize with an unknown version", json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "1999-01-01" } })).await;
    s.send("ping", json!({ "jsonrpc": "2.0", "id": "p", "method": "ping" })).await;
    s.send("a notification", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
    s.send("tools/list", json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" })).await;
    s.send("an unknown method", json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" })).await;
    s.send("no method", json!({ "jsonrpc": "2.0", "id": 5 })).await;
    s.send("an empty batch", json!([])).await;
    s.send("a batch", json!([{ "jsonrpc": "2.0", "id": 6, "method": "ping" }, 7, { "jsonrpc": "2.0", "method": "notifications/cancelled" }])).await;
    s.send("a call without a name", json!({ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {} })).await;

    s.tool("list_projects", "list_projects", json!({})).await;
    s.tool("read_project", "read_project", json!({ "projectId": "proj_mcp" })).await;
    s.tool("read_project without access", "read_project", json!({ "projectId": "proj_hidden" })).await;
    s.tool("read_project with bad input", "read_project", json!({})).await;
    s.tool("list_tickets", "list_tickets", json!({ "projectId": "proj_mcp", "status": "backlog", "limit": 1 })).await;
    s.tool("read_ticket", "read_ticket", json!({ "taskId": "ptask_mcp" })).await;
    s.tool("read_ticket elsewhere", "read_ticket", json!({ "taskId": "ptask_hidden" })).await;
    s.tool("read_ticket unknown", "read_ticket", json!({ "taskId": "ptask_missing" })).await;
    s.tool("list_notes", "list_notes", json!({ "projectId": "proj_mcp" })).await;
    s.tool("list_notes with dismissed", "list_notes", json!({ "projectId": "proj_mcp", "includeDismissed": true })).await;
    s.tool("read_note", "read_note", json!({ "projectId": "proj_mcp", "noteId": "pnote_open" })).await;
    s.tool("read_note dismissed", "read_note", json!({ "projectId": "proj_mcp", "noteId": "pnote_gone" })).await;
    s.tool("create_note", "create_note", json!({ "projectId": "proj_mcp", "body": "Upload limits", "requestKey": "note-1" })).await;
    s.tool("create_note again", "create_note", json!({ "projectId": "proj_mcp", "body": "Upload limits", "requestKey": "note-1" })).await;
    s.tool("create_note empty", "create_note", json!({ "projectId": "proj_mcp", "title": " ", "body": "", "requestKey": "note-2" })).await;
    s.tool("propose_work", "propose_work", json!({ "taskId": "ptask_mcp", "requestKey": "work-1", "reason": "Ship the changelog" })).await;
    s.tool("propose_work again", "propose_work", json!({ "taskId": "ptask_mcp", "requestKey": "work-1" })).await;
    s.tool("propose_work without an objective", "propose_work", json!({ "taskId": "ptask_empty", "requestKey": "work-2" })).await;
    s.tool("propose_work on a done ticket", "propose_work", json!({ "taskId": "ptask_done", "requestKey": "work-3", "objective": "Again" })).await;
    s.tool("propose_work with a bad risk", "propose_work", json!({ "taskId": "ptask_mcp", "requestKey": "work-4", "risk": "extreme" })).await;
    s.tool("create_project without the permission", "create_project", json!({ "name": "New" })).await;
    s.tool("an unknown tool", "drop_database", json!({})).await;
    s.rows("rows after the calls").await;

    let scopes = json!({ "scopes": ["project:read", "ticket:read", "note:create", "note:read", "work:propose", "project:create"] });
    server.call(Side::Rust, "PUT", &format!("/api/mcp/clients/{client}/grants/proj_mcp"), Some(&scopes)).await;
    s.tool("create_project from a path", "create_project", json!({ "name": "Local", "repository": { "remoteUrl": "/Users/me/code" } })).await;
    s.tool("create_project", "create_project", json!({ "name": "Billing", "description": "Invoices" })).await;
    s.rows("rows after creating a project").await;
}
