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

mod support;

use serde_json::{json, Value};
use std::time::{Duration, Instant};

use support::{start, Database, Server, Side, TOKEN};

/// Generated ids and timestamps differ between two writes by design.
fn is_generated(text: &str) -> bool {
    // An MCP token (and its display prefix) is random by design.
    if text.starts_with("apmcp_") {
        return true;
    }
    let id = ["rpol_", "rnode_", "redge_", "toolv_", "toolg_", "mcp_", "mcpgrant_", "memshare_", "memver_"].iter().any(|prefix| {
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
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;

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
    memory_writes(&mut check, &db).await;
    settings(&mut check, &db).await;
    project_workflow(&mut check, &db).await;
    commands(&mut check, &db).await;
    stream(&server, &db).await;

    // Auth: a request without the operator token is refused the same way.
    let anonymous = server.http.get(format!("{}/api/routing/node-kinds", server.base)).send().await.unwrap();
    assert_eq!(anonymous.status(), 401);
    assert_eq!(anonymous.headers().get("x-autopilot-auth").unwrap(), "required");

    let failures = std::mem::take(&mut check.failures);
    drop(check);
    drop(server);
    db.close().await;
    database.close().await;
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
        "?query=please%20can%20you%20check%20how%20billing%20charges%20and%20the%20old%20deploys%20work",
        "?query=thanks%2C%20okay", "?query=pipeline%20service",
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

/// `GET`/`PUT /api/projects/:id/workflow`: the cluster runs the TypeScript API
/// alone, so it answers these as the server does. Each side saves to its own
/// project.
async fn project_workflow(check: &mut Check<'_>, db: &sqlx::PgPool) {
    sqlx::query("insert into projects (id, name, slug) values ('proj_wf_rust', 'R', 'wf-rust'), ('proj_wf_ts', 'T', 'wf-ts')")
        .execute(db)
        .await
        .unwrap();
    let (rust, ts) = ("/api/projects/proj_wf_rust/workflow", "/api/projects/proj_wf_ts/workflow");
    check.same("GET", rust, None).await;
    check.same("GET", "/api/projects/nope/workflow", None).await;
    let node = |id: &str, lead: bool| json!({ "id": id, "title": id, "plugin": format!("autopilot.{id}"), "order": 0, "lead": lead });
    let refused = [
        json!({}),
        json!({ "workflow": null }),
        json!({ "workflow": { "version": 1, "name": "x", "nodes": [node("planning", false)] } }),
        json!({ "workflow": { "version": 1, "name": "x", "nodes": [node("planning", true), node("design", true)] } }),
        json!({ "workflow": { "version": 2, "name": "", "nodes": [] } }),
    ];
    for body in refused {
        check.same("PUT", rust, Some(body)).await;
    }
    check.same("PUT", "/api/projects/nope/workflow", Some(json!({ "workflow": { "version": 1, "name": "x", "nodes": [] } }))).await;
    let lean = json!({ "workflow": { "version": 1, "name": "Lean", "entry": "planning", "nodes": [node("planning", true)], "extra": 1 } });
    check.same_each("PUT", (rust, ts), (Some(lean.clone()), Some(lean)), &[]).await;
    check.same_each("GET", (rust, ts), (None, None), &[]).await;
}

/// Corrections and index rebuilds: each side corrects its own copy of the
/// same memory, so the answers and the chat events they write must match.
async fn memory_writes(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let p = "proj_notes";
    for statement in [
        "insert into planning_conversations (id, project_id, title) values ('pconv_mem', 'proj_notes', 'Memory talk')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, adapter) values ('pturn_mem', 'planning', 'pconv_mem', 'pconv_mem', 'scripted')",
        "insert into memories (id, project_id, title, statement, tags, importance, source_session_surface, source_session_id, search_vector)
         values ('mem_fix_ts', 'proj_notes', 'Retry limit', 'Retries are bounded at three attempts.', '[\"billing\"]', 3, 'planning', 'pturn_mem', null),
                ('mem_fix_rust', 'proj_notes', 'Retry limit', 'Retries are bounded at three attempts.', '[\"billing\"]', 3, 'planning', 'pturn_mem', null)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let renames = [("mem_fix_ts", "mem_fix_rust")];
    let base = format!("/api/projects/{p}/memories");
    let paths = (format!("{base}/mem_fix_rust"), format!("{base}/mem_fix_ts"));
    for body in [
        json!({ "expectedRevision": 1, "statement": "  Retries are bounded at four attempts now. ", "tags": ["Billing", " Ops Team "], "reason": "Raised" }),
        json!({ "expectedRevision": 1, "statement": "A stale correction of the retry count." }),
        json!({ "expectedRevision": 2, "title": "Retry ceiling", "importance": 5 }),
        json!({ "expectedRevision": 3, "statement": "The deploy key is api_key = sk_live_ABCDEFGHIJKLMNOPQRSTUV now." }),
        json!({ "expectedRevision": 3, "statement": "Too short" }),
        json!({ "statement": "No revision was given for this." }),
        json!({ "expectedRevision": 3, "retire": true, "reason": "No longer true" }),
        Value::Null,
    ] {
        check.same_each("PATCH", (&paths.0, &paths.1), (Some(body.clone()), Some(body)), &renames).await;
    }
    check.same("PATCH", &format!("{base}/mem_missing"), Some(json!({ "expectedRevision": 1, "reason": "x" }))).await;
    check.same("PATCH", "/api/projects/nope/memories/mem_fix_rust", Some(json!({ "expectedRevision": 1 }))).await;
    check.same("GET", &format!("{base}/mem_fix_rust"), None).await;

    // The chat events each side wrote: TypeScript's first, then Rust's, per correction.
    let rows: Vec<(String, String, String, Option<String>, Value)> = sqlx::query_as(
        "select type, chat_surface, chat_id, turn_id, payload from events
          where chat_id = 'pconv_mem' and type = 'memory.corrected' order by seq",
    )
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(rows.len(), 6, "three successful corrections on each side wrote a chat event each");
    for pair in rows.chunks(2) {
        let ts = serde_json::to_string(&json!([pair[0].0, pair[0].1, pair[0].2, pair[0].3, pair[0].4])).unwrap().replace("mem_fix_ts", "mem_fix_rust");
        let rust = json!([pair[1].0, pair[1].1, pair[1].2, pair[1].3, pair[1].4]);
        check.compare("event", "memory.corrected row", (200, rust), (200, serde_json::from_str(&ts).unwrap()), true);
    }

    // Rebuilds answer `building`, then finish `ready`. Each side starts from the
    // same index state: TypeScript's rebuild is undone before Rust's.
    let rebuild = format!("{base}/rebuild-index");
    let unindexed: Vec<String> =
        sqlx::query_scalar("select id from memories where project_id = 'proj_notes' and search_vector is null")
            .fetch_all(db)
            .await
            .unwrap();
    let before: Option<(String, Option<chrono::DateTime<chrono::Utc>>, Option<String>)> =
        sqlx::query_as("select status, indexed_at, error from memory_index_state where project_id = 'proj_notes'")
            .fetch_optional(db)
            .await
            .unwrap();
    let ready = async || {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status: String = sqlx::query_scalar("select status from memory_index_state where project_id = 'proj_notes'")
                .fetch_one(db)
                .await
                .unwrap();
            if status == "ready" {
                return;
            }
            assert!(Instant::now() < deadline, "the rebuild never finished (status {status})");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let ts = check.server.call(Side::TypeScript, "POST", &rebuild, None).await;
    ready().await;
    sqlx::query("update memories set search_vector = null where id = any($1)").bind(&unindexed).execute(db).await.unwrap();
    if let Some((status, indexed_at, error)) = &before {
        sqlx::query("update memory_index_state set status = $2, indexed_at = $3, error = $4 where project_id = $1")
            .bind("proj_notes")
            .bind(status)
            .bind(indexed_at)
            .bind(error)
            .execute(db)
            .await
            .unwrap();
    }
    let mut rust = check.server.call(Side::Rust, "POST", &rebuild, None).await;
    ready().await;
    // TypeScript counts the unindexed memories after scheduling the rebuild,
    // so its `pending` depends on whether the rebuild already ran. Rust answers
    // before the rebuild starts: the count it started from, every time.
    assert_eq!(rust.1["index"]["pending"], json!(unindexed.len()), "{}", rust.1);
    let mut ts = ts;
    for answer in [&mut rust.1, &mut ts.1] {
        answer["index"].as_object_mut().map(|index| index.remove("pending"));
    }
    check.compare("POST", &rebuild, rust, ts, true);
    check.same("POST", "/api/projects/nope/memories/rebuild-index", None).await;
    check.same("GET", &format!("{base}/status"), None).await;
}

/// Writes this server makes reach a client holding `/api/stream`, which the
/// TypeScript API serves: the chat event of a correction, the planning hint
/// beside it, and the projects hint after a workflow is saved.
async fn stream(server: &Server, db: &sqlx::PgPool) {
    let mut response = server
        .http
        .get(format!("{}/api/stream", server.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("opening the stream");
    assert_eq!(response.status(), 200);
    let (sender, mut messages) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let reader = tokio::spawn(async move {
        let mut buffer = String::new();
        while let Ok(Some(chunk)) = response.chunk().await {
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buffer.find("\n\n") {
                let frame: String = buffer.drain(..end + 2).collect();
                for line in frame.lines() {
                    if let Some(data) = line.strip_prefix("data: ") {
                        if let Ok(message) = serde_json::from_str::<Value>(data) {
                            let _ = sender.send(message);
                        }
                    }
                }
            }
        }
    });
    let mut wait_for = async |what: &str, matches: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, messages.recv()).await {
                Ok(Some(message)) if matches(&message) => return message,
                Ok(Some(_)) => continue,
                _ => panic!("the stream never delivered {what}"),
            }
        }
    };
    // Live messages start after the snapshot that closes the replay.
    wait_for("the snapshot", &|message| message["kind"] == "snapshot").await;

    let revision: i32 = sqlx::query_scalar("select revision from memories where id = 'mem_fix_rust'").fetch_one(db).await.unwrap();
    let corrected = server
        .call(
            Side::Rust,
            "PATCH",
            "/api/projects/proj_notes/memories/mem_fix_rust",
            Some(&json!({ "expectedRevision": revision, "retire": false, "reason": "Stream check" })),
        )
        .await;
    assert_eq!(corrected.0, 200, "{}", corrected.1);
    let chat = wait_for("the correction's chat row", &|message| {
        message["kind"] == "chat" && message["event"]["type"] == "memory.corrected" && message["event"]["payload"]["reason"] == "Stream check"
    })
    .await;
    assert_eq!((chat["surface"].as_str(), chat["id"].as_str()), (Some("planning"), Some("pconv_mem")));
    assert!(chat["seq"].as_i64().is_some_and(|seq| seq > 0) && chat["seq"] == chat["event"]["seq"]);
    wait_for("the planning hint", &|message| {
        message == &json!({ "kind": "planning", "projectId": "proj_notes", "conversationId": "pconv_mem" })
    })
    .await;

    let workflow = server.call(Side::Rust, "GET", "/api/projects/proj_notes/workflow", None).await;
    assert_eq!(workflow.0, 200, "{}", workflow.1);
    let saved = server
        .call(Side::Rust, "PUT", "/api/projects/proj_notes/workflow", Some(&json!({ "workflow": workflow.1["workflow"] })))
        .await;
    assert_eq!(saved.0, 200, "{}", saved.1);
    wait_for("the projects hint", &|message| message == &json!({ "kind": "projects" })).await;

    let reset = server
        .call(Side::Rust, "POST", "/api/commands", Some(&json!({ "type": "layout.reset", "payload": {} })))
        .await;
    assert_eq!(reset.0, 200, "{}", reset.1);
    wait_for("the workspace hint", &|message| message == &json!({ "kind": "workspace" })).await;
    reader.abort();
}

/// The workspace layout row, to put back between two sides' writes: every
/// layout command bumps its revision, so each side must start from the same one.
async fn layout_row(db: &sqlx::PgPool) -> Option<(Option<Value>, i32)> {
    sqlx::query_as("select layout, revision from workspace_layouts where id = 'default'").fetch_optional(db).await.unwrap()
}

async fn restore_layout(db: &sqlx::PgPool, row: &Option<(Option<Value>, i32)>) {
    sqlx::query("delete from workspace_layouts where id = 'default'").execute(db).await.unwrap();
    if let Some((layout, revision)) = row {
        sqlx::query("insert into workspace_layouts (id, layout, revision) values ('default', $1, $2)")
            .bind(layout)
            .bind(revision)
            .execute(db)
            .await
            .unwrap();
    }
}

/// `POST /api/commands`: the types this server runs answer as TypeScript's
/// do; every other type is forwarded and answers exactly as TypeScript does;
/// an idempotency key recorded by either side replays on the other.
async fn commands(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let command = |kind: &str, payload: Value| json!({ "type": kind, "payload": payload });
    let settings = [
        json!({ "autoUpdate": false }),
        json!({ "harnessFallbackOrder": [" codex ", "claude", "codex"] }),
        json!({ "harnessDefaults": { "allowedHarnesses": ["claude"], "harnessModels": { "claude": "sonnet" } } }),
        json!({ "harnessDefaults": { "bogus": 1 } }),
        json!({ "autoUpdate": true, "jevApiKey": "  a-jev-key  " }),
        json!({ "jevApiKey": "only-the-key" }),
        json!({ "jevApiKey": null }),
        json!({ "jevApiKey": "" }),
        json!({ "autoUpdate": "yes" }),
        json!({ "harnessFallbackOrder": [""] }),
        json!({}),
    ];
    for payload in &settings {
        check.same("POST", "/api/commands", Some(command("app.settings.update", payload.clone()))).await;
        check.same("PUT", "/api/settings", Some(payload.clone())).await;
        check.same("POST", "/api/settings", Some(payload.clone())).await;
    }
    check.same("POST", "/api/commands", Some(json!({ "type": "app.settings.update" }))).await;
    check.same("GET", "/api/settings", None).await;

    // Layouts: each side saves from the same stored row.
    let workspace = check.server.call(Side::TypeScript, "GET", "/api/workspace", None).await;
    assert_eq!(workspace.0, 200, "{}", workspace.1);
    let layout = workspace.1["layout"].clone();
    let mut renamed = layout.clone();
    if let Some(view) = renamed["views"].as_array_mut().and_then(|views| views.first_mut()) {
        view["shortcut"] = json!("cmd-9");
    }
    for payload in [
        json!({ "layout": renamed }),
        json!({ "layout": layout, "revision": 0 }),
        json!({ "layout": layout, "revision": 999 }),
        json!({ "layout": {} }),
        json!({}),
    ] {
        let before = layout_row(db).await;
        let ts = check.server.call(Side::TypeScript, "POST", "/api/commands", Some(&command("layout.save", payload.clone()))).await;
        restore_layout(db, &before).await;
        let rust = check.server.call(Side::Rust, "POST", "/api/commands", Some(&command("layout.save", payload))).await;
        check.compare("POST", "/api/commands layout.save", rust, ts, true);
    }
    let before = layout_row(db).await;
    let ts = check.server.call(Side::TypeScript, "POST", "/api/commands", Some(&command("layout.reset", json!({})))).await;
    restore_layout(db, &before).await;
    let rust = check.server.call(Side::Rust, "POST", "/api/commands", Some(&command("layout.reset", json!({})))).await;
    check.compare("POST", "/api/commands layout.reset", rust, ts, true);

    // Types this server does not run are forwarded unchanged.
    for body in [
        json!({ "type": "no.such.command", "payload": {} }),
        command("task.retry", json!({})),
        command("plugin.enable", json!({ "pluginId": "nope" })),
        json!({ "payload": {} }),
        json!("not a command"),
    ] {
        check.same("POST", "/api/commands", Some(body)).await;
    }

    // An idempotency key recorded by one side replays on the other, and the
    // replay does not run the command again.
    let first = command("app.settings.update", json!({ "autoUpdate": true }));
    let second = command("app.settings.update", json!({ "autoUpdate": false }));
    for (writer, reader, key) in [(Side::TypeScript, Side::Rust, "parity-key-1"), (Side::Rust, Side::TypeScript, "parity-key-2")] {
        let headers = [("x-idempotency-key", key)];
        let written = check.server.call_with(writer, "POST", "/api/commands", Some(&first), &headers).await;
        let replayed = check.server.call_with(reader, "POST", "/api/commands", Some(&second), &headers).await;
        check.compare("POST", &format!("/api/commands replay of {key}"), replayed, written, false);
        let stored: Value = sqlx::query_scalar("select value from app_settings where key = 'autoUpdate'").fetch_one(db).await.unwrap();
        assert_eq!(stored, json!(true), "a replayed command does not run again ({key})");
    }
}
