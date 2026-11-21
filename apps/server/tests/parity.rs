//! The routes this server owns answer exactly as the TypeScript API does.
//!
//! Until the TypeScript API is gone, a ported route has two implementations,
//! the way the contracts have two: the TypeScript one is the reference and
//! this test keeps them identical. It starts the server (which starts the
//! TypeScript API) over a fresh database, sends each request twice, once to
//! this server and once with `x-autopilot-legacy: 1` (which the server
//! forwards when `AUTOPILOT_PARITY=1`), and compares status and JSON.
//!
//! Needs the checkout's `node_modules` (`pnpm install`); without them it is
//! skipped with a notice, so `cargo test` works in a Rust-only checkout.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const TOKEN: &str = "parity-test-operator-token-0123456789";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

struct Server {
    child: Child,
    base: String,
    http: reqwest::Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        // SAFETY: plain signal delivery to the child we started.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn start(data_dir: &Path, database_url: &str) -> Server {
    let port = free_port();
    let child = Command::new(env!("CARGO_BIN_EXE_autopilot-server"))
        .current_dir(repo_root())
        .env("DATA_DIR", data_dir)
        .env("PORT", port.to_string())
        .env("DATABASE_URL", database_url)
        .env("AUTOPILOT_PARITY", "1")
        .env("AUTOPILOT_API_TOKEN", TOKEN)
        .env("AUTOPILOT_WORKER_TOKEN", TOKEN)
        .env("AUTOPILOT_REPO_ROOT", repo_root())
        // Nothing here should reach a tracker or a forge.
        .env("AUTOPILOT_TRACKER_SYNC_MS", "0")
        .env_remove("AUTOPILOT_API_TOKEN_FILE")
        .env_remove("AUTOPILOT_LEGACY_API_URL")
        .stdin(Stdio::null())
        .spawn()
        .expect("starting autopilot-server");
    let server = Server { child, base: format!("http://127.0.0.1:{port}"), http: reqwest::Client::new() };
    let deadline = Instant::now() + Duration::from_secs(240);
    loop {
        if let Ok(response) = server.http.get(format!("{}/api/health", server.base)).send().await {
            if response.status().is_success() {
                return server;
            }
        }
        assert!(Instant::now() < deadline, "autopilot-server did not become healthy");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Rust,
    TypeScript,
}

impl Server {
    async fn call(&self, side: Side, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let mut request = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.base))
            .bearer_auth(TOKEN);
        if side == Side::TypeScript {
            request = request.header("x-autopilot-legacy", "1");
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.expect("request");
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

/// Generated ids and timestamps differ between two writes by design.
fn is_generated(text: &str) -> bool {
    // An MCP token (and its display prefix) is random by design.
    if text.starts_with("apmcp_") {
        return true;
    }
    let id = ["rpol_", "rnode_", "redge_", "toolv_", "toolg_", "mcp_", "mcpgrant_", "memshare_"].iter().any(|prefix| {
        text.strip_prefix(prefix).is_some_and(|rest| rest.len() == 10 && rest.chars().all(|c| c.is_ascii_hexdigit()))
    });
    let timestamp = text.len() == 24 && text.ends_with('Z') && text.as_bytes()[10] == b'T';
    id || timestamp
}

/// Numbers compare by value (JavaScript has one number type), and with
/// `mask` generated ids and timestamps compare as equal.
fn normalize(value: &Value, mask: bool) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64()),
        Value::String(text) if mask && is_generated(text) => json!("<generated>"),
        Value::Array(items) => Value::Array(items.iter().map(|item| normalize(item, mask)).collect()),
        Value::Object(map) => {
            let mut sorted: Vec<_> = map.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(sorted.into_iter().map(|(k, v)| (k.clone(), normalize(v, mask))).collect())
        }
        other => other.clone(),
    }
}

struct Check<'a> {
    server: &'a Server,
    failures: Vec<String>,
}

impl Check<'_> {
    /// A read: both sides answer the same request over the same rows.
    async fn same(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let rust = self.server.call(Side::Rust, method, path, body.as_ref()).await;
        let ts = self.server.call(Side::TypeScript, method, path, body.as_ref()).await;
        self.compare(method, path, rust.clone(), ts, false);
        rust.1
    }

    /// A write: each side performs it once; generated values are masked.
    async fn same_write(&mut self, method: &str, rust_path: &str, ts_path: &str, body: Option<Value>) -> (Value, Value) {
        let ts = self.server.call(Side::TypeScript, method, ts_path, body.as_ref()).await;
        let rust = self.server.call(Side::Rust, method, rust_path, body.as_ref()).await;
        self.compare(method, rust_path, rust.clone(), ts.clone(), true);
        (rust.1, ts.1)
    }

    /// A write where each side acts on its own record: the TypeScript answer
    /// has each `from` replaced by its `to` before the two are compared.
    async fn same_each(
        &mut self,
        method: &str,
        (rust_path, ts_path): (&str, &str),
        (rust_body, ts_body): (Option<Value>, Option<Value>),
        renames: &[(&str, &str)],
    ) -> (Value, Value) {
        let ts = self.server.call(Side::TypeScript, method, ts_path, ts_body.as_ref()).await;
        let rust = self.server.call(Side::Rust, method, rust_path, rust_body.as_ref()).await;
        let mut text = serde_json::to_string(&ts.1).unwrap();
        for (from, to) in renames {
            text = text.replace(from, to);
        }
        self.compare(method, rust_path, rust.clone(), (ts.0, serde_json::from_str(&text).unwrap()), true);
        (rust.1, ts.1)
    }

    fn compare(&mut self, method: &str, path: &str, rust: (u16, Value), ts: (u16, Value), mask: bool) {
        let (rust_json, ts_json) = (normalize(&rust.1, mask), normalize(&ts.1, mask));
        if rust.0 != ts.0 || rust_json != ts_json {
            self.failures.push(format!(
                "{method} {path}\n  rust       {} {}\n  typescript {} {}",
                rust.0,
                serde_json::to_string(&rust_json).unwrap(),
                ts.0,
                serde_json::to_string(&ts_json).unwrap()
            ));
        }
    }
}

fn graph(model: &str) -> Value {
    json!({
        "nodes": [
            { "id": "in", "kind": "input.context", "label": "Context", "config": {}, "position": { "x": 40, "y": 60 } },
            { "id": "risk", "kind": "condition.risk", "label": "Risky?", "config": { "risks": "high, critical" }, "position": { "x": 200, "y": 60.5 } },
            { "id": "big", "kind": "model.fallback", "label": "Big", "config": { "model": "claude/sonnet" }, "position": { "x": 380, "y": 0 } },
            { "id": "fb", "kind": "model.fallback", "label": "Fallback", "config": { "model": model }, "position": { "x": 380, "y": 120 } },
        ],
        "edges": [
            { "id": "e1", "fromNode": "in", "fromPort": "next", "toNode": "risk", "toPort": "in" },
            { "id": "e2", "fromNode": "risk", "fromPort": "match", "toNode": "big", "toPort": "in" },
            { "id": "e3", "fromNode": "risk", "fromPort": "no-match", "toNode": "fb", "toPort": "in" },
        ],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn owned_routes_answer_as_the_typescript_api_does() {
    if !repo_root().join("node_modules/tsx/dist/cli.mjs").is_file() {
        eprintln!("skipped: run `pnpm install` so the TypeScript API can start");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    autopilot_server::pglite_runtime::repair();
    let engine = pglite::PGlite::open_multi_process(dir.path().join("pg"), pglite::MultiProcessOptions {
        extra_connections: 30,
        ..Default::default()
    })
    .await
    .unwrap();
    let url = engine.unix_uri().await.unwrap();
    let server = start(&dir.path().join("data"), &url).await;
    let db = sqlx::PgPool::connect(&url).await.unwrap();

    // One online runtime reporting a healthy catalog, a failed one, a legacy
    // model list and harnesses this control plane does not offer.
    let capabilities = json!({
        "harnesses": [
            { "id": "claude", "adapter": "claude", "models": { "status": "ok", "checkedAt": "2026-11-01T00:00:00.000Z",
              "models": [{ "id": "sonnet", "label": "Sonnet", "default": true }, "opus", { "model": "haiku", "displayName": "Haiku" }] } },
            { "id": "opencode", "adapter": "opencode", "models": { "status": "error", "models": [], "detail": "probe failed" } },
            { "id": "not-offered", "adapter": "ghost", "models": { "status": "ok", "models": ["x"] } },
        ],
        "adapters": ["claude", "codex", "scripted", "ghost"],
        "models": ["codex/gpt-5", "codex/default"],
    });
    sqlx::query(
        "insert into runtimes (id, name, capabilities, status, token, last_seen) values ('rt_parity', 'parity', $1, 'online', 'x', now())",
    )
    .bind(&capabilities)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("update projects set configuration = '{\"allowedHarnesses\":[\"claude\",\"codex\"]}'::jsonb where id = 'proj_notes'")
        .execute(&db)
        .await
        .unwrap();

    let mut check = Check { server: &server, failures: Vec::new() };
    routing(&mut check).await;
    tools(&mut check, &db).await;
    mcp(&mut check, &db).await;
    memory(&mut check, &db).await;
    settings(&mut check, &db).await;

    // Auth: a request without the operator token is refused the same way.
    let anonymous = server.http.get(format!("{}/api/routing/node-kinds", server.base)).send().await.unwrap();
    assert_eq!(anonymous.status(), 401);
    assert_eq!(anonymous.headers().get("x-autopilot-auth").unwrap(), "required");

    let failures = std::mem::take(&mut check.failures);
    drop(check);
    drop(server);
    db.close().await;
    engine.close().await.unwrap();
    assert!(failures.is_empty(), "{} difference(s):\n{}", failures.len(), failures.join("\n"));
}

async fn routing(check: &mut Check<'_>) {
    let p = "proj_notes";

    check.same("GET", "/api/routing/node-kinds", None).await;
    check.same("GET", &format!("/api/routing/catalog?projectId={p}"), None).await;
    check.same("GET", "/api/routing/catalog", None).await;
    check.same("GET", "/api/routing/catalog?projectId=nope", None).await;
    check.same("GET", &format!("/api/routing/policies?projectId={p}"), None).await;
    check.same("GET", "/api/routing/policies?projectId=nope", None).await;
    check.same("GET", "/api/routing/policies", None).await;
    check.same("GET", &format!("/api/routing/selection?projectId={p}"), None).await;
    check.same("GET", "/api/routing/policies/rpol_missing", None).await;

    let valid = json!({ "projectId": p, "policy": named("  Risky work  ", "codex/gpt-5") });
    let mut invalid = graph("ghost/x");
    invalid["edges"] = json!([]);
    check.same("POST", "/api/routing/policies/validate", Some(valid.clone())).await;
    check.same("POST", "/api/routing/policies/validate", Some(json!({ "projectId": p, "policy": invalid }))).await;
    check.same("POST", "/api/routing/policies/validate", Some(json!({ "projectId": "nope", "policy": {} }))).await;
    check.same("POST", "/api/routing/policies/validate", Some(json!({}))).await;
    for sample in [
        json!({ "prompt": "fix it", "task": { "title": "T", "objective": "O", "risk": "high", "tags": ["a", 1] } }),
        json!({ "prompt": "small" }),
        Value::Null,
    ] {
        let mut body = valid.clone();
        body["sample"] = sample;
        check.same("POST", "/api/routing/policies/dry-run", Some(body)).await;
    }
    check.same("POST", "/api/routing/policies/dry-run", Some(json!({ "projectId": "nope", "policy": { "name": "" } }))).await;

    // Creates: a full graph with a fixed position, a starter graph, a refusal.
    let mut placed = valid.clone();
    placed["policy"]["position"] = json!(7);
    let (rust_a, ts_a) = check.same_write("POST", "/api/routing/policies", "/api/routing/policies", Some(placed)).await;
    let starter = json!({ "projectId": p, "name": "Starter", "position": 9 });
    check.same_write("POST", "/api/routing/policies", "/api/routing/policies", Some(starter)).await;
    check
        .same_write("POST", "/api/routing/policies", "/api/routing/policies", Some(json!({ "projectId": p, "policy": invalid_graph() })))
        .await;
    check.same_write("POST", "/api/routing/policies", "/api/routing/policies", Some(json!({ "policy": {} }))).await;

    let created = |side: &str, body: &Value| {
        let id = body["policy"]["id"].as_str().map(str::to_string);
        id.unwrap_or_else(|| panic!("{side} did not create a policy: {body}"))
    };
    let rust_id = created("rust", &rust_a);
    let ts_id = created("typescript", &ts_a);
    check.same("GET", &format!("/api/routing/policies/{rust_id}"), None).await;
    check.same("GET", &format!("/api/routing/policies?projectId={p}"), None).await;

    // Updates: a rename that keeps the stored position, and a refusal.
    let rename = json!({ "policy": named("Renamed", "claude/opus") });
    check
        .same_write("PUT", &format!("/api/routing/policies/{rust_id}"), &format!("/api/routing/policies/{ts_id}"), Some(rename))
        .await;
    check
        .same_write(
            "PUT",
            &format!("/api/routing/policies/{rust_id}"),
            &format!("/api/routing/policies/{ts_id}"),
            Some(json!({ "policy": invalid_graph() })),
        )
        .await;
    check.same_write("PUT", "/api/routing/policies/rpol_missing", "/api/routing/policies/rpol_missing", Some(json!({}))).await;

    // Selection: choosing a policy, then archiving the selected one is refused.
    for body in [
        json!({ "projectId": p, "selection": { "mode": "policy", "policyId": rust_id, "accountId": " acct " } }),
        json!({ "projectId": p, "selection": { "mode": "policy" } }),
        json!({ "projectId": p, "selection": { "mode": "policy", "policyId": "rpol_missing" } }),
        json!({ "selection": { "mode": "automatic" } }),
    ] {
        check.same_write("PUT", "/api/routing/selection", "/api/routing/selection", Some(body)).await;
    }
    check.same("GET", &format!("/api/routing/selection?projectId={p}"), None).await;
    check.same_write("DELETE", &format!("/api/routing/policies/{rust_id}"), &format!("/api/routing/policies/{rust_id}"), None).await;
    check
        .same_write("PUT", "/api/routing/selection", "/api/routing/selection", Some(json!({ "projectId": p, "selection": { "mode": "automatic" } })))
        .await;
    // Archiving: each side archives its own policy, then a second archive is refused.
    check.same_write("DELETE", &format!("/api/routing/policies/{rust_id}"), &format!("/api/routing/policies/{ts_id}"), None).await;
    check.same_write("DELETE", &format!("/api/routing/policies/{rust_id}"), &format!("/api/routing/policies/{ts_id}"), None).await;
    check.same("GET", &format!("/api/routing/policies?projectId={p}"), None).await;
}

async fn tools(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let p = "proj_notes";
    // A project integration whose config holds a secret a definition may name.
    sqlx::query(
        "insert into project_integrations (id, project_id, provider, name, config)
         values ('int_parity', 'proj_notes', 'linear', 'Linear', '{\"apiKey\": \"secret\", \"token\": \"  \"}'::jsonb)",
    )
    .execute(db)
    .await
    .unwrap();

    for path in [
        "/api/tools".to_string(),
        format!("/api/tools?projectId={p}"),
        "/api/tools/roles".to_string(),
        "/api/tools/secrets".to_string(),
        format!("/api/tools/secrets?projectId=%20{p}%20"),
        format!("/api/tools/effective?projectId={p}&role=pm"),
        format!("/api/tools/effective?projectId={p}&role=nobody"),
        "/api/tools/effective?role=pm".to_string(),
    ] {
        check.same("GET", &path, None).await;
    }

    // Creates: each side makes its own tool; refusals are the same for both.
    let definition = |key: &str| json!({
        "key": key,
        "name": "  Parity search ",
        "description": "Finds things",
        "permission": "search:read",
        "parameters": [
            { "name": "query", "type": "string", "description": "What to find", "required": true },
            { "name": "token", "type": "string", "secret": true },
        ],
        "secretRef": "integration:linear:apiKey",
    });
    let renames = [("parity.ts", "parity.rust"), ("tool_parity_ts", "tool_parity_rust")];
    let (rust, ts) = check
        .same_each("POST", ("/api/tools", "/api/tools"), (Some(definition("parity.rust")), Some(definition("parity.ts"))), &renames)
        .await;
    let rust_id = rust["tool"]["id"].as_str().unwrap_or_else(|| panic!("rust did not create a tool: {rust}")).to_string();
    let ts_id = ts["tool"]["id"].as_str().unwrap_or_else(|| panic!("typescript did not create a tool: {ts}")).to_string();
    for refused in [
        definition("pr.open"),
        json!({ "key": "Bad Key", "name": "x", "permission": "a" }),
        json!({ "key": "no.ref", "name": "x", "permission": "a", "parameters": [{ "name": "s", "secret": true }] }),
        json!({ "key": "bad.ref", "name": "x", "permission": "a", "secretRef": "plain" }),
        json!({}),
        Value::Null,
    ] {
        check.same_write("POST", "/api/tools", "/api/tools", Some(refused)).await;
    }

    // Updates: a new version, then the same again (no change), a key change, refusals.
    let both = |path: &str| (path.replace("{id}", &rust_id), path.replace("{id}", &ts_id));
    let (rust_path, ts_path) = both("/api/tools/{id}");
    for patch in [
        json!({ "name": "Renamed", "parameters": [{ "name": "query", "required": true }], "secretRef": null }),
        json!({ "name": "Renamed", "parameters": [{ "name": "query", "required": true }], "secretRef": null }),
        json!({ "key": "other.key" }),
        json!({ "permission": "Not Valid" }),
        json!({ "parameters": [{ "name": "s", "secret": true }] }),
    ] {
        check.same_each("PUT", (&rust_path, &ts_path), (Some(patch.clone()), Some(patch)), &renames).await;
    }
    check.same("PUT", "/api/tools/tool_missing", Some(json!({ "name": "x" }))).await;

    // Grants on each side's tool, then revoking them.
    let (rust_grants, ts_grants) = both("/api/tools/{id}/grants");
    let mut granted = Vec::new();
    for body in [
        json!({ "scopeKind": "role", "scopeId": "pm" }),
        json!({ "scopeKind": "project", "scopeId": p, "version": 1 }),
        json!({ "scopeKind": "role", "scopeId": "nobody" }),
        json!({ "scopeKind": "project", "scopeId": "nope" }),
        json!({ "scopeKind": "role", "scopeId": "design", "version": 9 }),
        json!({ "scopeKind": "team", "scopeId": "x" }),
    ] {
        let (rust, ts) = check.same_each("POST", (&rust_grants, &ts_grants), (Some(body.clone()), Some(body)), &renames).await;
        if let (Some(r), Some(t)) = (rust["grant"]["id"].as_str(), ts["grant"]["id"].as_str()) {
            granted.push((r.to_string(), t.to_string()));
        }
    }
    check.same("POST", "/api/tools/tool_missing/grants", Some(json!({ "scopeKind": "role", "scopeId": "pm" }))).await;
    check.same("GET", &format!("/api/tools/effective?projectId={p}&role=pm"), None).await;
    for (rust_grant, ts_grant) in &granted {
        let paths = (format!("{rust_grants}/{rust_grant}"), format!("{ts_grants}/{ts_grant}"));
        check.same_each("DELETE", (&paths.0, &paths.1), (None, None), &renames).await;
    }
    check.same_write("DELETE", &format!("{rust_grants}/toolg_missing"), &format!("{ts_grants}/toolg_missing"), None).await;
    let listed = check.same("GET", &format!("/api/tools?projectId={p}"), None).await;
    // The plugin tool is executable only because the plugin runtime recorded
    // it as in effect; both sides agreeing on `false` would hide a broken record.
    let plugin_tool = listed["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["key"] == "autopilot.github.repository.search"))
        .unwrap_or_else(|| panic!("the GitHub plugin's tool is not in the library: {listed}"));
    assert_eq!(plugin_tool["executable"], json!(true), "a plugin tool in effect is executable");
}

fn named(name: &str, model: &str) -> Value {
    let mut policy = graph(model);
    policy["name"] = json!(name);
    policy
}

/// A graph whose only path ends on a harness the project may not run.
fn invalid_graph() -> Value {
    let mut graph = graph("ghost/x");
    graph["nodes"][2]["config"]["model"] = json!("opencode/whatever");
    graph["name"] = json!("Not allowed");
    graph
}

async fn mcp(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let p = "proj_notes";
    check.same("GET", "/api/mcp", None).await;
    check.same("GET", "/api/mcp/clients", None).await;

    // Creates: each side makes its own client, with and without a project grant.
    let renames = [("Parity TS", "Parity Rust")];
    let created = |name: &str| json!({ "name": format!("  {name} "), "projectId": p, "scopes": ["note:read", "project:read"] });
    let (rust, ts) = check
        .same_each("POST", ("/api/mcp/clients", "/api/mcp/clients"), (Some(created("Parity Rust")), Some(created("Parity TS"))), &renames)
        .await;
    let rust_id = rust["client"]["id"].as_str().unwrap_or_else(|| panic!("rust did not create a client: {rust}")).to_string();
    let ts_id = ts["client"]["id"].as_str().unwrap_or_else(|| panic!("typescript did not create a client: {ts}")).to_string();
    let bare = |name: &str| json!({ "name": name });
    check.same_each("POST", ("/api/mcp/clients", "/api/mcp/clients"), (Some(bare("Parity Rust")), Some(bare("Parity TS"))), &renames).await;
    for refused in [
        json!({}),
        json!({ "name": "  " }),
        json!({ "name": "x", "scopes": ["nope"] }),
        json!({ "name": "x", "projectId": "nope" }),
        Value::Null,
    ] {
        check.same_write("POST", "/api/mcp/clients", "/api/mcp/clients", Some(refused)).await;
    }
    check.same("GET", "/api/mcp/clients", None).await;

    // Grants on each side's client.
    let each = |path: &str| (path.replace("{id}", &rust_id), path.replace("{id}", &ts_id));
    let grants = each(&format!("/api/mcp/clients/{{id}}/grants/{p}"));
    for body in [json!({ "scopes": ["ticket:read", "project:read", "ticket:read"] }), json!({ "scopes": [] }), json!({ "scopes": "x" }), json!({})] {
        check.same_each("PUT", (&grants.0, &grants.1), (Some(body.clone()), Some(body)), &renames).await;
    }
    let unknown_project = each("/api/mcp/clients/{id}/grants/nope");
    check
        .same_each("PUT", (&unknown_project.0, &unknown_project.1), (Some(json!({ "scopes": [] })), Some(json!({ "scopes": [] }))), &renames)
        .await;
    check.same("PUT", &format!("/api/mcp/clients/mcp_missing/grants/{p}"), Some(json!({ "scopes": [] }))).await;

    // The call log, read with every filter and limit shape.
    sqlx::query(
        "insert into mcp_calls (id, client_id, client_name, project_id, tool, request_key, outcome, detail, created_at) values
           ('mcpcall_a', 'mcp_x', 'X', 'proj_notes', 'project.read', null, 'ok', '{}'::jsonb, now() - interval '1 minute'),
           ('mcpcall_b', 'mcp_x', 'X', null, 'note.create', 'k1', 'refused', '{\"reason\": \"scope\"}'::jsonb, now())",
    )
    .execute(db)
    .await
    .unwrap();
    for query in ["", "?limit=1", "?limit=abc", "?limit=0", "?limit=1e3", "?clientId=mcp_x&limit=%201%20", "?projectId=%20proj_notes%20&limit=12", "?clientId="] {
        check.same("GET", &format!("/api/mcp/calls{query}"), None).await;
    }

    // Rotating, then revoking grants and clients, and what a revoked client refuses.
    let rotate = each("/api/mcp/clients/{id}/rotate");
    check.same_each("POST", (&rotate.0, &rotate.1), (None, None), &renames).await;
    check.same("POST", "/api/mcp/clients/mcp_missing/rotate", None).await;
    for _ in 0..2 {
        check.same_each("DELETE", (&grants.0, &grants.1), (None, None), &renames).await;
    }
    let revoke = each("/api/mcp/clients/{id}/revoke");
    for _ in 0..2 {
        check.same_each("POST", (&revoke.0, &revoke.1), (None, None), &renames).await;
    }
    check.same_each("POST", (&rotate.0, &rotate.1), (None, None), &renames).await;
    check.same_each("PUT", (&grants.0, &grants.1), (Some(json!({ "scopes": [] })), Some(json!({ "scopes": [] }))), &renames).await;
    check.same("GET", "/api/mcp/clients", None).await;

    // The protocol endpoint is still the TypeScript API's, reached through the server.
    check.same("POST", "/api/mcp", Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))).await;
}

async fn memory(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let p = "proj_notes";
    for statement in [
        "insert into projects (id, name, slug) values ('proj_other', 'Other', 'other')",
        "insert into memories (id, project_id, title, statement, tags, importance, status, author_kind, author_id, search_vector)
         values ('mem_billing', 'proj_notes', 'Billing retries', 'The billing API retries failed charges three times before giving up.',
                 '[\"billing\", \"api\"]', 5, 'active', 'pm', 'pm',
                 to_tsvector('english', 'Billing retries The billing API retries failed charges three times'))",
        "insert into memories (id, project_id, title, statement, tags, importance, status, author_kind, author_id, updated_at, assessed_at,
                 source_session_surface, source_session_id, search_vector)
         values ('mem_old', 'proj_notes', '', 'Deploys used to run from the old pipeline.', '[]', 2, 'superseded', 'worker', 'rt_1',
                 now() - interval '30 days', now() - interval '30 days', 'planning', 'turn_1', to_tsvector('english', 'Deploys old pipeline'))",
        "insert into memories (id, project_id, title, statement, tags, importance, status, search_vector)
         values ('mem_shared', 'proj_other', 'Shared rule', 'Every service logs in JSON with a request id.', '[\"logging\"]', 4, 'active',
                 to_tsvector('english', 'Shared rule Every service logs in JSON'))",
        "insert into memories (id, project_id, title, statement, tags, importance) values ('mem_unindexed', 'proj_notes', 'Fresh', 'Not indexed yet.', '[]', 3)",
        "insert into memory_shares (id, memory_id, from_project_id, to_project_id) values ('memshare_x', 'mem_shared', 'proj_other', 'proj_notes')",
        "insert into memory_versions (id, memory_id, project_id, revision, title, statement, tags, importance, status, correction_reason)
         values ('memver_1', 'mem_billing', 'proj_notes', 1, 'Billing retries', 'The billing API retries twice.', '[\"billing\"]', 4, 'active', 'first')",
        "insert into memory_candidates (id, project_id, session_kind, session_id, author_id, statement, evidence, tags, status, content_hash, created_at)
         values ('memcand_1', 'proj_notes', 'run', 'run_mem', 'rt_1', 'Tests need the fixture database.', 'test output', '[\"tests\"]', 'pending', 'h1', now() - interval '1 hour'),
                ('memcand_2', 'proj_notes', 'run', 'run_mem', 'rt_1', 'Rejected learning.', '', '[]', 'rejected', 'h2', now())",
        "insert into workstreams (id, project_id, title, branch) values ('ws_mem', 'proj_notes', 'Memory run', 'mem')",
        "insert into tasks (id, workstream_id, title) values ('task_mem', 'ws_mem', 'Memory run')",
        "insert into runs (id, task_id, workstream_id, adapter) values ('run_mem', 'task_mem', 'ws_mem', 'scripted'), ('run_bare', 'task_mem', 'ws_mem', 'scripted')",
        "insert into memory_injections (id, project_id, subject_kind, subject_id, snapshot, created_at)
         values ('meminj_1', 'proj_notes', 'worker_run', 'run_mem', '{\"selection\": {\"note\": \"kept as written\", \"items\": [], \"extra\": 1}}', now() - interval '1 minute'),
                ('meminj_2', 'proj_notes', 'worker_run', 'run_bare', '{}', now())",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    let base = format!("/api/projects/{p}/memories");
    for query in [
        "", "?query=billing", "?query=retries&tag=API", "?status=all", "?status=superseded", "?author=rt_1", "?limit=1&offset=1",
        "?query=nothing%20matches%20this", "?query=%25_", "?limit=abc", "?limit=50", "?status=gone", "?tag=logging",
    ] {
        check.same("GET", &format!("{base}{query}"), None).await;
    }
    check.same("GET", &format!("{base}?query={}", "x".repeat(401)), None).await;
    check.same("GET", "/api/projects/nope/memories", None).await;
    for path in [
        format!("{base}/status"),
        "/api/projects/proj_other/memories/status".to_string(),
        "/api/projects/nope/memories/status".to_string(),
        format!("{base}/worker-contexts"),
        format!("{base}/candidates"),
        format!("{base}/candidates?status=all"),
        format!("{base}/candidates?status=rejected"),
        format!("{base}/mem_billing"),
        format!("{base}/mem_shared"),
        "/api/projects/proj_other/memories/mem_shared".to_string(),
        format!("{base}/mem_missing"),
        "/api/workstreams/ws_mem/memory-context".to_string(),
        "/api/workstreams/ws_missing/memory-context".to_string(),
    ] {
        check.same("GET", &path, None).await;
    }

    // Sharing is idempotent, so both sides can share the same memory; then the refusals.
    let share = format!("{base}/mem_billing/share");
    check.same_write("POST", &share, &share, Some(json!({ "projectId": "proj_other" }))).await;
    check.same_write("POST", &share, &share, Some(json!({ "projectId": "proj_other" }))).await;
    for (path, body) in [
        (share.clone(), json!({ "projectId": p })),
        (share.clone(), json!({ "projectId": "nope" })),
        (share.clone(), json!({})),
        (format!("{base}/mem_shared/share"), json!({ "projectId": "proj_other" })),
        (format!("{base}/mem_missing/share"), json!({ "projectId": "proj_other" })),
    ] {
        check.same_write("POST", &path, &path, Some(body)).await;
    }
    check.same("GET", "/api/projects/proj_other/memories?status=all", None).await;
}

async fn settings(check: &mut Check<'_>, db: &sqlx::PgPool) {
    check.same("GET", "/api/settings", None).await;
    sqlx::query(
        "insert into app_settings (key, value) values
           ('jev:apiKey', '{\"apiKey\": \" saved \"}'),
           ('autoUpdate', 'false'),
           ('harnessFallbackOrder', '[\" codex \", \"claude\", \"codex\"]')
         on conflict (key) do update set value = excluded.value",
    )
    .execute(db)
    .await
    .unwrap();
    check.same("GET", "/api/settings", None).await;
}
