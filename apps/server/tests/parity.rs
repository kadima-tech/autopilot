//! The routes this server owns answer as recorded.
//!
//! Each group's requests run in order against one side, over a fresh
//! database, and every answer (status and JSON, with generated ids and
//! timestamps masked) must equal the one in `tests/fixtures/parity/<group>.json`.
//! The recordings were written from the TypeScript handlers these routes
//! replaced, so they hold the port to what clients got before; the handlers
//! have since been deleted, and a route is changed in Rust alone. A
//! deliberate change is re-recorded with `PARITY_RECORD=rust` and reviewed as
//! a fixture diff (see `docs/server.md`).
//!
//! Two checks still ask both languages, because both still answer: command
//! types the server forwards, and an idempotency key replayed across them.
//! Those send `x-autopilot-legacy: 1`, which the server forwards when
//! `AUTOPILOT_PARITY=1`.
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
    let id = ["rpol_", "rnode_", "redge_", "toolv_", "toolg_", "mcp_", "mcpgrant_", "memshare_", "memver_", "audit_", "pnote_", "pntr_", "irl_", "prof_", "bracct_", "pmcp_", "cfg_", "pconv_"].iter().any(|prefix| {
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
        // A credential store key embeds its server's id (`mcp:pmcp_…:TOKEN`).
        Value::String(text) if mask && text.split(':').any(is_generated) => {
            json!(text.split(':').map(|part| if is_generated(part) { "<generated>" } else { part }).collect::<Vec<_>>().join(":"))
        }
        Value::Array(items) => Value::Array(items.iter().map(|item| normalize(item, mask)).collect()),
        Value::Object(map) => {
            let mut sorted: Vec<_> = map.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(sorted.into_iter().map(|(k, v)| {
                let normalized = if mask && k == "citation" {
                    v.as_str().and_then(|citation| {
                        let mut parts: Vec<_> = citation.split(" · ").collect();
                        let date = *parts.get(3)?;
                        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
                        // Keep checking the date's relationship to the row;
                        // only its generated value varies between runs.
                        if let Some(assessed) = map.get("assessedAt").and_then(Value::as_str).filter(|at| is_generated(at)) {
                            assert_eq!(date, &assessed[..10], "a memory citation must use its assessment date");
                        }
                        parts[3] = "<generated>";
                        Some(json!(parts.join(" · ")))
                    }).unwrap_or_else(|| normalize(v, mask))
                } else {
                    normalize(v, mask)
                };
                (k.clone(), normalized)
            }).collect())
        }
        other => other.clone(),
    }
}

#[test]
fn citation_dates_follow_the_row_without_expiring_the_recording() {
    let citation = |date: &str| json!({
        "citation": format!("mem_test · v2 · pm · {date} · shared from proj_other"),
        "assessedAt": format!("{date}T12:00:00.000Z"),
    });
    assert_eq!(normalize(&citation("2026-12-01"), true), normalize(&citation("2026-12-02"), true));
    let mut wrong = citation("2026-12-02");
    wrong["assessedAt"] = json!("2026-12-03T12:00:00.000Z");
    assert!(std::panic::catch_unwind(|| normalize(&wrong, true)).is_err());
}

/// Which side a run answers from, and whether it writes the recordings.
///
/// By default the Rust server answers and each answer must equal the
/// recording. `PARITY_RECORD=rust` writes the Rust answers as the new
/// recordings instead (after a deliberate change; review the fixture diff).
/// A group is first recorded from the TypeScript handler it replaces
/// (`PARITY_RECORD=typescript`), before that handler is deleted.
/// `PARITY_RECORD_GROUPS=notes,usage` records only those groups and
/// verifies the rest.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Verify,
    Record(Side),
}

fn mode(group: &str) -> Mode {
    let only = std::env::var("PARITY_RECORD_GROUPS").unwrap_or_default();
    if !only.trim().is_empty() && !only.split(',').any(|name| name.trim() == group) {
        return Mode::Verify;
    }
    match std::env::var("PARITY_RECORD").as_deref() {
        Ok("rust") => Mode::Record(Side::Rust),
        Ok("typescript") => Mode::Record(Side::TypeScript),
        Ok(other) if !other.is_empty() => panic!("PARITY_RECORD is `rust` or `typescript`, not {other:?}"),
        _ => Mode::Verify,
    }
}

fn fixture(group: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/parity/{group}.json"))
}

/// A path with its generated ids masked, so it names the same step in every run.
fn masked_path(path: &str) -> String {
    path.split('/').map(|segment| if is_generated(segment) { "<generated>" } else { segment }).collect::<Vec<_>>().join("/")
}

/// One group's requests, in order: answered by one side and either recorded
/// or compared with the recording, step by step.
struct Check<'a> {
    server: &'a Server,
    group: &'static str,
    mode: Mode,
    steps: Vec<Value>,
    recorded: Vec<Value>,
    failures: Vec<String>,
}

impl<'a> Check<'a> {
    fn new(server: &'a Server, group: &'static str) -> Check<'a> {
        let mode = mode(group);
        let recorded = match mode {
            Mode::Record(_) => Vec::new(),
            Mode::Verify => {
                let path = fixture(group);
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|err| panic!("{}: {err}; record it with PARITY_RECORD=rust", path.display()));
                // Generated dates also appear inside memory citations. Apply
                // the same masking to old recordings and today's answers.
                let mut entries: Vec<Value> = serde_json::from_str(&text).unwrap();
                for entry in &mut entries {
                    entry["request"] = normalize(&entry["request"], true);
                    entry["response"] = normalize(&entry["response"], true);
                }
                entries
            }
        };
        Check { server, group, mode, steps: Vec::new(), recorded, failures: Vec::new() }
    }

    fn side(&self) -> Side {
        match self.mode {
            Mode::Record(side) => side,
            Mode::Verify => Side::Rust,
        }
    }

    /// A request to the side under test; its answer is recorded or checked.
    async fn same(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        self.call(method, path, body).await.1
    }

    async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call_with(method, path, body, &[]).await
    }

    async fn call_with(&mut self, method: &str, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (u16, Value) {
        let answer = self.server.call_with(self.side(), method, path, body.as_ref(), headers).await;
        self.observe(&format!("{method} {}", masked_path(path)), body, answer.clone());
        answer
    }

    /// Something other than an HTTP answer that must stay the same, such as
    /// the chat events a write stored.
    fn observe(&mut self, step: &str, request: Option<Value>, (status, body): (u16, Value)) {
        let entry = json!({
            "step": step,
            "request": request.map(|body| normalize(&body, true)),
            "status": status,
            "response": normalize(&body, true),
        });
        let index = self.steps.len();
        if self.mode == Mode::Verify {
            match self.recorded.get(index) {
                Some(expected) if expected == &entry => {}
                Some(expected) => self.failures.push(format!(
                    "{} step {index}: {step}\n  recorded {}\n  rust     {}",
                    self.group,
                    serde_json::to_string(expected).unwrap(),
                    serde_json::to_string(&entry).unwrap()
                )),
                None => self.failures.push(format!("{} step {index}: {step} is not recorded", self.group)),
            }
        }
        self.steps.push(entry);
    }

    /// Writes the recording, or reports the differences.
    fn finish(self) -> Vec<String> {
        match self.mode {
            Mode::Record(_) => {
                let path = fixture(self.group);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, serde_json::to_string_pretty(&self.steps).unwrap() + "\n").unwrap();
                Vec::new()
            }
            Mode::Verify => {
                let mut failures = self.failures;
                if self.steps.len() < self.recorded.len() {
                    failures.push(format!("{}: {} recorded step(s) were never made", self.group, self.recorded.len() - self.steps.len()));
                }
                failures
            }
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
async fn owned_routes_answer_as_recorded() {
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

    let mut failures = Vec::new();
    failures.extend(routing(&server).await);
    failures.extend(tools(&server, &db).await);
    failures.extend(mcp(&server, &db).await);
    failures.extend(memory(&server, &db).await);
    failures.extend(memory_writes(&server, &db).await);
    failures.extend(settings(&server, &db).await);
    failures.extend(commands(&server).await);
    failures.extend(notes(&server, &db).await);
    failures.extend(client_devices(&server, &db).await);
    failures.extend(usage(&server, &db).await);
    failures.extend(note_commands(&server, &db).await);
    failures.extend(runtimes(&server, &db).await);
    failures.extend(investigations(&server, &db).await);
    failures.extend(vault(&server, &db).await);
    failures.extend(broker(&server, &db).await);
    failures.extend(note_captures(&server, &db).await);
    failures.extend(project_task_commands(&server, &db).await);
    failures.extend(design_capabilities(&server, &db).await);
    failures.extend(harnesses(&server, &db).await);
    failures.extend(harness_commands(&server).await);
    failures.extend(project_commands(&server, &db).await);
    failures.extend(workstream_events(&server, &db).await);
    failures.extend(access_grants(&server, &db).await);
    failures.extend(project_mcps(&server, &db).await);
    failures.extend(project_mcp_commands(&server, &db).await);
    forwarded_commands(&server).await;
    idempotency_across_languages(&server, &db).await;
    stream(&server, &db).await;

    // Auth: a request without the operator token is refused.
    let anonymous = server.http.get(format!("{}/api/routing/node-kinds", server.base)).send().await.unwrap();
    assert_eq!(anonymous.status(), 401);
    assert_eq!(anonymous.headers().get("x-autopilot-auth").unwrap(), "required");

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

fn id_of(answer: &Value, pointer: &str) -> String {
    answer.pointer(pointer).and_then(Value::as_str).unwrap_or_else(|| panic!("no {pointer} in {answer}")).to_string()
}

async fn routing(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "routing");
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

    // Creates: a full graph with a fixed position, a starter graph, refusals.
    let mut placed = valid.clone();
    placed["policy"]["position"] = json!(7);
    let created = check.same("POST", "/api/routing/policies", Some(placed)).await;
    check.same("POST", "/api/routing/policies", Some(json!({ "projectId": p, "name": "Starter", "position": 9 }))).await;
    check.same("POST", "/api/routing/policies", Some(json!({ "projectId": p, "policy": invalid_graph() }))).await;
    check.same("POST", "/api/routing/policies", Some(json!({ "policy": {} }))).await;
    let id = id_of(&created, "/policy/id");
    let policy = format!("/api/routing/policies/{id}");
    check.same("GET", &policy, None).await;
    check.same("GET", &format!("/api/routing/policies?projectId={p}"), None).await;

    // Updates: a rename that keeps the stored position, and refusals.
    check.same("PUT", &policy, Some(json!({ "policy": named("Renamed", "claude/opus") }))).await;
    check.same("PUT", &policy, Some(json!({ "policy": invalid_graph() }))).await;
    check.same("PUT", "/api/routing/policies/rpol_missing", Some(json!({}))).await;

    // Selection: choosing the policy, then archiving the selected one is refused.
    for body in [
        json!({ "projectId": p, "selection": { "mode": "policy", "policyId": id, "accountId": " acct " } }),
        json!({ "projectId": p, "selection": { "mode": "policy" } }),
        json!({ "projectId": p, "selection": { "mode": "policy", "policyId": "rpol_missing" } }),
        json!({ "selection": { "mode": "automatic" } }),
    ] {
        check.same("PUT", "/api/routing/selection", Some(body)).await;
    }
    check.same("GET", &format!("/api/routing/selection?projectId={p}"), None).await;
    check.same("DELETE", &policy, None).await;
    check.same("PUT", "/api/routing/selection", Some(json!({ "projectId": p, "selection": { "mode": "automatic" } }))).await;
    // Archiving, then a second archive is refused.
    check.same("DELETE", &policy, None).await;
    check.same("DELETE", &policy, None).await;
    check.same("GET", &format!("/api/routing/policies?projectId={p}"), None).await;
    check.finish()
}

async fn tools(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "tools");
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

    // A create, then the refusals.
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
    let created = check.same("POST", "/api/tools", Some(definition("parity.search"))).await;
    let id = id_of(&created, "/tool/id");
    for refused in [
        definition("pr.open"),
        json!({ "key": "Bad Key", "name": "x", "permission": "a" }),
        json!({ "key": "no.ref", "name": "x", "permission": "a", "parameters": [{ "name": "s", "secret": true }] }),
        json!({ "key": "bad.ref", "name": "x", "permission": "a", "secretRef": "plain" }),
        json!({}),
        Value::Null,
    ] {
        check.same("POST", "/api/tools", Some(refused)).await;
    }

    // Updates: a new version, then the same again (no change), a key change, refusals.
    let tool = format!("/api/tools/{id}");
    for patch in [
        json!({ "name": "Renamed", "parameters": [{ "name": "query", "required": true }], "secretRef": null }),
        json!({ "name": "Renamed", "parameters": [{ "name": "query", "required": true }], "secretRef": null }),
        json!({ "key": "other.key" }),
        json!({ "permission": "Not Valid" }),
        json!({ "parameters": [{ "name": "s", "secret": true }] }),
    ] {
        check.same("PUT", &tool, Some(patch)).await;
    }
    check.same("PUT", "/api/tools/tool_missing", Some(json!({ "name": "x" }))).await;

    // Grants, then revoking them.
    let grants = format!("{tool}/grants");
    let mut granted = Vec::new();
    for body in [
        json!({ "scopeKind": "role", "scopeId": "pm" }),
        json!({ "scopeKind": "project", "scopeId": p, "version": 1 }),
        json!({ "scopeKind": "role", "scopeId": "nobody" }),
        json!({ "scopeKind": "project", "scopeId": "nope" }),
        json!({ "scopeKind": "role", "scopeId": "design", "version": 9 }),
        json!({ "scopeKind": "team", "scopeId": "x" }),
    ] {
        let answer = check.same("POST", &grants, Some(body)).await;
        if let Some(grant) = answer["grant"]["id"].as_str() {
            granted.push(grant.to_string());
        }
    }
    check.same("POST", "/api/tools/tool_missing/grants", Some(json!({ "scopeKind": "role", "scopeId": "pm" }))).await;
    check.same("GET", &format!("/api/tools/effective?projectId={p}&role=pm"), None).await;
    for grant in &granted {
        check.same("DELETE", &format!("{grants}/{grant}"), None).await;
    }
    check.same("DELETE", &format!("{grants}/toolg_missing"), None).await;
    let listed = check.same("GET", &format!("/api/tools?projectId={p}"), None).await;
    // The plugin tool is executable only because the plugin runtime recorded
    // it as in effect; a recording of `false` would hide a broken record.
    let plugin_tool = listed["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["key"] == "autopilot.github.repository.search"))
        .unwrap_or_else(|| panic!("the GitHub plugin's tool is not in the library: {listed}"));
    assert_eq!(plugin_tool["executable"], json!(true), "a plugin tool in effect is executable");
    check.finish()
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

async fn mcp(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "mcp");
    let p = "proj_notes";
    check.same("GET", "/api/mcp", None).await;
    check.same("GET", "/api/mcp/clients", None).await;

    // Creates, with and without a project grant, then the refusals.
    let created = check
        .same("POST", "/api/mcp/clients", Some(json!({ "name": "  Parity ", "projectId": p, "scopes": ["note:read", "project:read"] })))
        .await;
    let id = id_of(&created, "/client/id");
    check.same("POST", "/api/mcp/clients", Some(json!({ "name": "Parity bare" }))).await;
    for refused in [
        json!({}),
        json!({ "name": "  " }),
        json!({ "name": "x", "scopes": ["nope"] }),
        json!({ "name": "x", "projectId": "nope" }),
        Value::Null,
    ] {
        check.same("POST", "/api/mcp/clients", Some(refused)).await;
    }
    check.same("GET", "/api/mcp/clients", None).await;

    // Grants on the client.
    let client = format!("/api/mcp/clients/{id}");
    let grants = format!("{client}/grants/{p}");
    for body in [json!({ "scopes": ["ticket:read", "project:read", "ticket:read"] }), json!({ "scopes": [] }), json!({ "scopes": "x" }), json!({})] {
        check.same("PUT", &grants, Some(body)).await;
    }
    check.same("PUT", &format!("{client}/grants/nope"), Some(json!({ "scopes": [] }))).await;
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

    // Rotating, then revoking grants and the client, and what a revoked client refuses.
    let rotate = format!("{client}/rotate");
    check.same("POST", &rotate, None).await;
    check.same("POST", "/api/mcp/clients/mcp_missing/rotate", None).await;
    for _ in 0..2 {
        check.same("DELETE", &grants, None).await;
    }
    for _ in 0..2 {
        check.same("POST", &format!("{client}/revoke"), None).await;
    }
    check.same("POST", &rotate, None).await;
    check.same("PUT", &grants, Some(json!({ "scopes": [] }))).await;
    check.same("GET", "/api/mcp/clients", None).await;
    check.finish()
}

async fn memory(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "memory");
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

    // Sharing is idempotent; then the refusals.
    let share = format!("{base}/mem_billing/share");
    check.same("POST", &share, Some(json!({ "projectId": "proj_other" }))).await;
    check.same("POST", &share, Some(json!({ "projectId": "proj_other" }))).await;
    for (path, body) in [
        (share.clone(), json!({ "projectId": p })),
        (share.clone(), json!({ "projectId": "nope" })),
        (share.clone(), json!({})),
        (format!("{base}/mem_shared/share"), json!({ "projectId": "proj_other" })),
        (format!("{base}/mem_missing/share"), json!({ "projectId": "proj_other" })),
    ] {
        check.same("POST", &path, Some(body)).await;
    }
    check.same("GET", "/api/projects/proj_other/memories?status=all", None).await;
    check.finish()
}

async fn settings(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "settings");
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
    check.finish()
}

/// Corrections and index rebuilds, with the chat events the corrections write.
async fn memory_writes(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "memory-writes");
    let p = "proj_notes";
    for statement in [
        "insert into planning_conversations (id, project_id, title) values ('pconv_mem', 'proj_notes', 'Memory talk')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, adapter) values ('pturn_mem', 'planning', 'pconv_mem', 'pconv_mem', 'scripted')",
        "insert into memories (id, project_id, title, statement, tags, importance, source_session_surface, source_session_id, search_vector)
         values ('mem_fix', 'proj_notes', 'Retry limit', 'Retries are bounded at three attempts.', '[\"billing\"]', 3, 'planning', 'pturn_mem', null)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let base = format!("/api/projects/{p}/memories");
    let memory = format!("{base}/mem_fix");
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
        check.same("PATCH", &memory, Some(body)).await;
    }
    check.same("PATCH", &format!("{base}/mem_missing"), Some(json!({ "expectedRevision": 1, "reason": "x" }))).await;
    check.same("PATCH", "/api/projects/nope/memories/mem_fix", Some(json!({ "expectedRevision": 1 }))).await;
    check.same("GET", &memory, None).await;

    // The chat events the corrections wrote.
    let rows: Vec<(String, String, String, Option<String>, Value)> = sqlx::query_as(
        "select type, chat_surface, chat_id, turn_id, payload from events
          where chat_id = 'pconv_mem' and type = 'memory.corrected' order by seq",
    )
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3, "three successful corrections wrote a chat event each");
    let events = Value::Array(rows.into_iter().map(|row| json!([row.0, row.1, row.2, row.3, row.4])).collect());
    check.observe("memory.corrected events", None, (200, events));

    // A rebuild answers `building`, then finishes `ready`.
    let rebuild = format!("{base}/rebuild-index");
    let unindexed: i64 = sqlx::query_scalar("select count(*) from memories where project_id = 'proj_notes' and search_vector is null")
        .fetch_one(db)
        .await
        .unwrap();
    let (status, mut answer) = server.call(check.side(), "POST", &rebuild, None).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state: String = sqlx::query_scalar("select status from memory_index_state where project_id = 'proj_notes'")
            .fetch_one(db)
            .await
            .unwrap();
        if state == "ready" {
            break;
        }
        assert!(Instant::now() < deadline, "the rebuild never finished (status {state})");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // TypeScript counted the unindexed memories after scheduling the rebuild,
    // so its `pending` depended on whether the rebuild already ran; it is not
    // recorded. Rust answers before the rebuild starts: the count it started from.
    if check.side() == Side::Rust {
        assert_eq!(answer["index"]["pending"], json!(unindexed), "{answer}");
    }
    answer["index"].as_object_mut().map(|index| index.remove("pending"));
    check.observe(&format!("POST {rebuild}"), None, (status, answer));
    check.same("POST", "/api/projects/nope/memories/rebuild-index", None).await;
    check.same("GET", &format!("{base}/status"), None).await;
    check.finish()
}

/// Writes this server makes reach a client holding `/api/stream`, which the
/// TypeScript API serves: the chat event of a correction, the planning hint
/// beside it, the projects hint after a workflow is saved, the workspace hint
/// after a layout reset, and the notes and capture tray hints a note's
/// creation and move send.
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

    let revision: i32 = sqlx::query_scalar("select revision from memories where id = 'mem_fix'").fetch_one(db).await.unwrap();
    let corrected = server
        .call(
            Side::Rust,
            "PATCH",
            "/api/projects/proj_notes/memories/mem_fix",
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

    for payload in [json!({ "projectId": "proj_notes" }), json!({ "projectId": "proj_notes", "name": "Stream check" })] {
        let kind = if payload.get("name").is_some() { "project.application.save" } else { "project.routing.save" };
        let saved = server.call(Side::Rust, "POST", "/api/commands", Some(&command(kind, payload))).await;
        assert_eq!(saved.0, 200, "{}", saved.1);
        wait_for("the projects hint", &|message| message == &json!({ "kind": "projects" })).await;
    }

    let created = server
        .call(Side::Rust, "POST", "/api/commands", Some(&command("projectNote.create", json!({ "projectId": "proj_notes", "title": "Stream check" }))))
        .await;
    assert_eq!(created.0, 200, "{}", created.1);
    wait_for("the notes hint", &|message| message == &json!({ "kind": "notes", "projectId": "proj_notes" })).await;
    let moved = server
        .call(
            Side::Rust,
            "POST",
            "/api/commands",
            Some(&command("projectNote.transfer", json!({ "projectId": "proj_notes", "noteId": created.1["result"]["noteId"], "targetProjectId": "proj_other" }))),
        )
        .await;
    assert_eq!(moved.0, 200, "{}", moved.1);
    wait_for("the source project's notes hint", &|message| message == &json!({ "kind": "notes", "projectId": "proj_notes" })).await;
    wait_for("the target project's notes hint", &|message| message == &json!({ "kind": "notes", "projectId": "proj_other" })).await;
    wait_for("the capture tray hint", &|message| message == &json!({ "kind": "note-captures" })).await;

    for statement in [
        "insert into project_tasks (id, project_id, title) values ('ptask_stream', 'proj_notes', 'Stream feature')",
        "insert into project_tasks (id, project_id, title, kind, design_for_task_id) values ('ptask_stream_d', 'proj_notes', 'Design: stream', 'design', 'ptask_stream')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let skipped = server
        .call(Side::Rust, "POST", "/api/commands", Some(&command("projectTask.skipDesign", json!({ "taskId": "ptask_stream", "reason": "Stream check" }))))
        .await;
    assert_eq!(skipped.0, 200, "{}", skipped.1);
    wait_for("the board hint", &|message| message == &json!({ "kind": "board" })).await;
    wait_for("the projects hint after a skip", &|message| message == &json!({ "kind": "projects" })).await;
    let mcp = command("project.mcp.save", json!({ "projectId": "proj_notes", "name": "Stream", "transport": "stdio", "command": "npx", "credentials": [{ "envVar": "KEY", "label": "Key" }] }));
    let saved = server.call(Side::Rust, "POST", "/api/commands", Some(&mcp)).await;
    assert_eq!(saved.0, 200, "{}", saved.1);
    wait_for("the MCP save's projects hint", &|message| message == &json!({ "kind": "projects" })).await;
    let ask = command("project.mcp.credential", json!({ "projectId": "proj_notes", "mcpId": saved.1["result"]["mcp"]["id"], "envVar": "KEY" }));
    let asked = server.call(Side::Rust, "POST", "/api/commands", Some(&ask)).await;
    assert_eq!(asked.0, 200, "{}", asked.1);
    let request = asked.1["result"]["request"].clone();
    let stored = server
        .call(Side::Rust, "POST", "/api/commands", Some(&command("config.value.save", json!({ "requestId": request["id"], "value": "k", "scope": "project" }))))
        .await;
    assert_eq!(stored.0, 200, "{}", stored.1);
    let chat = wait_for("the value's config.updated row", &|message| message["kind"] == "chat" && message["event"]["type"] == "config.updated").await;
    assert_eq!((chat["surface"].as_str(), &chat["id"]), (Some("planning"), &request["conversationId"]));
    assert_eq!(chat["event"]["payload"]["status"], "set");
    reader.abort();
}

fn command(kind: &str, payload: Value) -> Value {
    json!({ "type": kind, "payload": payload })
}

/// The command types this server runs: settings and layouts, and the
/// settings routes that run the same update.
async fn commands(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "commands");
    for payload in [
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
    ] {
        check.same("POST", "/api/commands", Some(command("app.settings.update", payload.clone()))).await;
        check.same("PUT", "/api/settings", Some(payload.clone())).await;
        check.same("POST", "/api/settings", Some(payload)).await;
    }
    check.same("POST", "/api/commands", Some(json!({ "type": "app.settings.update" }))).await;
    check.same("GET", "/api/settings", None).await;

    // Layouts, starting from the stored one (`GET /api/workspace` is still TypeScript's).
    let workspace = server.call(Side::Rust, "GET", "/api/workspace", None).await;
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
        check.same("POST", "/api/commands", Some(command("layout.save", payload))).await;
    }
    check.same("POST", "/api/commands", Some(command("layout.reset", json!({})))).await;
    check.finish()
}

/// Types this server does not run are forwarded unchanged: through the
/// server or straight to the TypeScript API, the answer is the same.
async fn forwarded_commands(server: &Server) {
    for body in [
        json!({ "type": "no.such.command", "payload": {} }),
        command("task.retry", json!({})),
        command("plugin.enable", json!({ "pluginId": "nope" })),
        json!({ "payload": {} }),
        json!("not a command"),
    ] {
        let through = server.call(Side::Rust, "POST", "/api/commands", Some(&body)).await;
        let direct = server.call(Side::TypeScript, "POST", "/api/commands", Some(&body)).await;
        assert_eq!(through, direct, "POST /api/commands {body}");
    }
}

/// An idempotency key recorded by one language replays on the other (both
/// read and write the same `command_log`), and the replay does not run the
/// command again.
async fn idempotency_across_languages(server: &Server, db: &sqlx::PgPool) {
    let first = command("app.settings.update", json!({ "autoUpdate": true }));
    let second = command("app.settings.update", json!({ "autoUpdate": false }));
    for (writer, reader, key) in [(Side::TypeScript, Side::Rust, "parity-key-1"), (Side::Rust, Side::TypeScript, "parity-key-2")] {
        let headers = [("x-idempotency-key", key)];
        let written = server.call_with(writer, "POST", "/api/commands", Some(&first), &headers).await;
        let replayed = server.call_with(reader, "POST", "/api/commands", Some(&second), &headers).await;
        assert_eq!(normalize(&replayed.1, false), normalize(&written.1, false), "replay of {key}");
        assert_eq!(replayed.0, written.0, "replay of {key}");
        let stored: Value = sqlx::query_scalar("select value from app_settings where key = 'autoUpdate'").fetch_one(db).await.unwrap();
        assert_eq!(stored, json!(true), "a replayed command does not run again ({key})");
    }
}

/// A project's notes: the collection with each filter, and single notes with
/// their routing, produced tickets and moves between projects.
async fn notes(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "notes");
    for statement in [
        "insert into project_tasks (id, project_id, title, status) values ('ptask_note1', 'proj_notes', 'Ship search', 'planned'),
                ('ptask_note2', 'proj_notes', 'Legacy ticket', 'done')",
        "insert into project_notes (id, project_id, title, body, status, revision, updated_at) values
           ('pnote_search', 'proj_notes', 'Search', '# Search\nFind notes **by title** and body, then [rank](http://x) them.', 'raw', 2, now() - interval '1 minute')",
        "insert into project_notes (id, project_id, title, body, status, captured_via, route_basis, route_confidence, route_shorthand, updated_at) values
           ('pnote_routed', 'proj_notes', 'Routed idea', 'Captured from the tray.', 'shaping', 'global-capture', 'content', 0.85, null, now() - interval '2 minutes'),
           ('pnote_short', 'proj_notes', '', 'Body only: the title is generated from this first line of text.', 'raw', 'pm-chat', 'shorthand', 1, '#notes', now() - interval '3 minutes')",
        "insert into project_notes (id, project_id, title, body, status, archived_at, archived_from, updated_at) values
           ('pnote_archived', 'proj_notes', 'Old idea', 'Not now.', 'archived', now() - interval '1 day', 'raw', now() - interval '4 minutes')",
        "insert into project_notes (id, project_id, title, body, status, dismissed_at, dismissed_reason, dismissed_from, updated_at) values
           ('pnote_dismissed', 'proj_notes', 'Dropped', 'Duplicate of search.', 'dismissed', now() - interval '1 day', 'Duplicate', 'shaping', now() - interval '5 minutes')",
        "insert into project_notes (id, project_id, title, body, status, promoted_task_id, promoted_at, archived_at, updated_at) values
           ('pnote_promoted', 'proj_notes', 'Promoted', 'Became a ticket.', 'archived', 'ptask_note1', now() - interval '2 days', now() - interval '2 days', now() - interval '6 minutes'),
           ('pnote_legacy', 'proj_notes', 'Legacy', 'Promoted before the link table.', 'promoted', 'ptask_note2', now() - interval '3 days', null, now() - interval '7 minutes')",
        "insert into project_note_tickets (id, project_id, note_id, task_id) values ('pnt_1', 'proj_notes', 'pnote_promoted', 'ptask_note1')",
        "insert into project_notes (id, project_id, title, body) values ('pnote_elsewhere', 'proj_other', 'Elsewhere', 'In another project.')",
        "insert into project_note_transfers (id, note_id, from_project_id, to_project_id, moved_by, note_revision, moved_at) values
           ('pntr_1', 'pnote_search', 'proj_other', 'proj_notes', 'local-user', 2, now() - interval '10 minutes')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let base = "/api/projects/proj_notes/notes";
    for query in [
        "", "?status=archived", "?status=dismissed", "?status=%20raw%20", "?status=bogus", "?includeArchived=1", "?includeDismissed=true",
        "?includeArchived=yes", "?q=search", "?q=BY%20TITLE", "?q=%20%20", "?q=nothing", "?status=raw&includeArchived=1&q=search",
    ] {
        check.same("GET", &format!("{base}{query}"), None).await;
    }
    check.same("GET", "/api/projects/nope/notes", None).await;
    for note in ["pnote_search", "pnote_routed", "pnote_short", "pnote_promoted", "pnote_legacy", "pnote_dismissed", "pnote_elsewhere", "pnote_missing"] {
        check.same("GET", &format!("{base}/{note}"), None).await;
    }
    check.same("GET", "/api/projects/nope/notes/pnote_search", None).await;
    check.finish()
}

/// Client devices: registering (again, with a changed decision, or refused),
/// approving, rejecting and removing, with the audit entries and the wrapped
/// vault key a refusal deletes.
async fn client_devices(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "client-devices");
    let key = "x25519:AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA";
    let register = |name: &str, public_key: &str| {
        command("device.register", json!({ "name": name, "host": " mac.local ", "os": "macos", "arch": "arm64", "machineId": "m1", "publicKey": public_key }))
    };
    check.same("GET", "/api/client-devices", None).await;
    let registered = check.same("POST", "/api/commands", Some(register("  Studio  ", key))).await;
    let id = id_of(&registered, "/result/device/id");
    check.same("POST", "/api/commands", Some(register("Studio renamed", &format!("  {key}  ")))).await;
    check.same("POST", "/api/commands", Some(register("", "x25519:KCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4_QEFCQ0RFRkc"))).await;
    for refused in [
        register("Bad", "ed25519:AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA"),
        register("Short", "x25519:AQID"),
        command("device.register", json!({ "name": "No key" })),
    ] {
        check.same("POST", "/api/commands", Some(refused)).await;
    }
    sqlx::query("insert into credential_vaults (id, recovery_wrap) values ('vault_parity', '{}'::jsonb) on conflict do nothing")
        .execute(db)
        .await
        .unwrap();
    let wrapped = async || -> i64 {
        sqlx::query_scalar("select count(*) from credential_vault_recipients where recipient_kind = 'device'").fetch_one(db).await.unwrap()
    };
    let device = format!("/api/client-devices/{id}");
    for decision in ["approve", "reject", "remove"] {
        sqlx::query(
            "insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, envelope)
             values ('vault_parity', 'device', $1, '{}'::jsonb) on conflict do nothing",
        )
        .bind(&id)
        .execute(db)
        .await
        .unwrap();
        check.same("POST", &format!("{device}/{decision}"), None).await;
        let left = wrapped().await;
        check.observe(&format!("wrapped device keys after {decision}"), None, (200, json!(left)));
        check.same("POST", "/api/commands", Some(register("Studio", key))).await;
    }
    for decision in ["approve", "reject", "remove"] {
        check.same("POST", &format!("/api/client-devices/cdev_missing/{decision}"), None).await;
    }
    check.same("GET", "/api/client-devices", None).await;
    let audit: Vec<(String, String, String, String, String, Value)> = sqlx::query_as(
        "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit
          where subject_kind = 'device' order by created_at, id",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let audit = Value::Array(audit.into_iter().map(|row| json!([row.0, row.1, row.2, row.3, row.4, row.5])).collect());
    check.observe("device audit entries", None, (200, audit));
    check.finish()
}

/// What runs consumed, for one project, over each window.
async fn usage(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "usage");
    // Whole seconds: a duration derived from the timestamps is then exact on both sides.
    for statement in [
        "insert into projects (id, name, slug) values ('proj_usage', 'Usage', 'usage')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_use', 'proj_usage', 'Metered work', 'use'),
                ('ws_use2', 'proj_usage', 'Other work', 'use2')",
        "insert into tasks (id, workstream_id, title) values ('task_use_a', 'ws_use', 'A'), ('task_use_b', 'ws_use2', 'B')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, input_tokens, output_tokens, cost_usd, duration_ms,
                usage_source, usage_detail, usage_recorded_at, started_at, finished_at, created_at) values
           ('run_use_1', 'task_use_a', 'ws_use', 'claude', 'claude/sonnet', 'completed', 1200, 300, 0.0123, 45000, 'harness', 'from the CLI',
            date_trunc('second', now()) - interval '3 hours' + interval '45 seconds',
            date_trunc('second', now()) - interval '3 hours', date_trunc('second', now()) - interval '3 hours' + interval '45 seconds',
            date_trunc('second', now()) - interval '3 hours'),
           ('run_use_2', 'task_use_a', 'ws_use', 'claude', 'claude/sonnet', 'failed', null, null, null, null, null, null, null,
            date_trunc('second', now()) - interval '2 hours', date_trunc('second', now()) - interval '2 hours' + interval '30 seconds',
            date_trunc('second', now()) - interval '2 hours'),
           ('run_use_3', 'task_use_b', 'ws_use2', 'codex', 'codex/gpt-5', 'completed', 500, null, null, null, 'harness', null, null,
            date_trunc('second', now()) - interval '40 days', date_trunc('second', now()) - interval '40 days' + interval '60 seconds',
            date_trunc('second', now()) - interval '40 days'),
           ('run_use_4', 'task_use_b', 'ws_use2', 'claude', null, 'queued', null, null, null, null, null, null, null, null, null,
            date_trunc('second', now()) - interval '1 hour'),
           ('run_use_5', 'task_use_b', 'ws_use2', 'codex', 'codex/gpt-5', 'completed', 2000, 800, 0.5, -5, 'platform', null, null,
            date_trunc('second', now()) - interval '10 days', date_trunc('second', now()) - interval '10 days' + interval '5 seconds',
            date_trunc('second', now()) - interval '10 days')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    for query in [
        "?projectId=proj_usage",
        "?projectId=%20proj_usage%20&period=week",
        "?projectId=proj_usage&period=month",
        "?projectId=proj_usage&period=year",
        "?projectId=proj_usage&since=1",
        "?projectId=proj_usage&since=9999999999999",
        "?projectId=proj_usage&since=abc&period=week",
        "?projectId=nope",
    ] {
        check.same("GET", &format!("/api/usage{query}"), None).await;
    }
    check.finish()
}

/// The note lifecycle commands: create, edit, shape, archive, restore and
/// move between projects, with every refusal.
async fn note_commands(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "note-commands");
    let p = "proj_notes";
    let run = |kind: &str, payload: Value| command(kind, payload);
    for payload in [
        json!({ "projectId": p, "title": "  ", "body": "" }),
        json!({ "projectId": "nope", "title": "x" }),
        json!({ "projectId": p, "title": "x".repeat(201) }),
        json!({ "projectId": p }),
    ] {
        check.same("POST", "/api/commands", Some(run("projectNote.create", payload))).await;
    }
    let titled = check.same("POST", "/api/commands", Some(run("projectNote.create", json!({ "projectId": p, "title": "Export", "body": "CSV and **JSON**" })))).await;
    let note = id_of(&titled, "/result/noteId");
    let untitled = check
        .same("POST", "/api/commands", Some(run("projectNote.create", json!({ "projectId": p, "body": "  An idea with no title, long enough that its generated title is cut where the limit falls in the text." }))))
        .await;
    let bare = id_of(&untitled, "/result/noteId");
    let step = |kind: &str, id: &str, extra: Value| {
        let mut payload = json!({ "projectId": p, "noteId": id });
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        run(kind, payload)
    };

    // Edits: a change, a stale revision, emptying it, the title alone.
    for payload in [
        step("projectNote.update", &note, json!({ "title": "Export data", "expectedRevision": 1 })),
        step("projectNote.update", &note, json!({ "body": "stale", "expectedRevision": 1 })),
        step("projectNote.update", &note, json!({ "title": " ", "body": "" })),
        step("projectNote.update", &note, json!({ "body": "Only CSV for now." })),
        step("projectNote.update", "pnote_nope0000", json!({ "title": "x" })),
    ] {
        check.same("POST", "/api/commands", Some(payload)).await;
    }
    // Shaping: an untitled note is refused only when its title is blank.
    sqlx::query("update project_notes set title = '' where id = $1").bind(&bare).execute(db).await.unwrap();
    for payload in [
        step("projectNote.shape", &bare, json!({})),
        step("projectNote.shape", &note, json!({ "expectedRevision": 9 })),
        step("projectNote.shape", &note, json!({})),
        step("projectNote.shape", &note, json!({})),
    ] {
        check.same("POST", "/api/commands", Some(payload)).await;
    }
    // Archiving and restoring, and what an archived note refuses.
    for payload in [
        step("projectNote.archive", &note, json!({})),
        step("projectNote.update", &note, json!({ "title": "x" })),
        step("projectNote.shape", &note, json!({})),
        step("projectNote.archive", &note, json!({})),
        step("projectNote.restore", &note, json!({})),
        step("projectNote.restore", &note, json!({})),
        step("projectNote.archive", "pnote_promoted", json!({})),
        step("projectNote.restore", "pnote_promoted", json!({})),
        step("projectNote.update", "pnote_legacy", json!({ "title": "x" })),
    ] {
        check.same("POST", "/api/commands", Some(payload)).await;
    }
    // A dismissed note comes back as it was, and its refinement item is offered again.
    for statement in [
        "insert into planning_conversations (id, project_id, title) values ('pconv_refine', 'proj_notes', 'Refine')",
        "insert into note_refinement_sessions (id, project_id, conversation_id) values ('nrs_1', 'proj_notes', 'pconv_refine')",
        "insert into note_refinement_items (id, session_id, note_id, state, reason) values ('nri_1', 'nrs_1', 'pnote_dismissed', 'dismissed', 'Duplicate')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("POST", "/api/commands", Some(step("projectNote.update", "pnote_dismissed", json!({ "title": "x" })))).await;
    check.same("POST", "/api/commands", Some(step("projectNote.restore", "pnote_dismissed", json!({})))).await;
    let item: (String, String) = sqlx::query_as("select state, reason from note_refinement_items where id = 'nri_1'").fetch_one(db).await.unwrap();
    check.observe("refinement item after restore", None, (200, json!([item.0, item.1])));

    // Moving between projects: the refusals, then a move that a capture follows.
    sqlx::query(
        "insert into note_captures (id, title, body, status, project_id, project_note_id) values ('ncap_1', 'Export', 'CSV', 'filed', 'proj_notes', $1)",
    )
    .bind(&note)
    .execute(db)
    .await
    .unwrap();
    for payload in [
        step("projectNote.transfer", &note, json!({ "targetProjectId": p })),
        step("projectNote.transfer", "pnote_nope0000", json!({ "targetProjectId": "proj_other" })),
        step("projectNote.transfer", "pnote_legacy", json!({ "targetProjectId": "proj_other" })),
        step("projectNote.transfer", "pnote_promoted", json!({ "targetProjectId": "proj_other" })),
        step("projectNote.transfer", &note, json!({ "targetProjectId": "proj_other", "expectedRevision": 1 })),
        step("projectNote.transfer", &note, json!({ "targetProjectId": "nope" })),
        step("projectNote.transfer", &note, json!({ "targetProjectId": "proj_other" })),
        step("projectNote.transfer", &note, json!({ "targetProjectId": "proj_usage" })),
    ] {
        check.same("POST", "/api/commands", Some(payload)).await;
    }
    let capture: Option<String> = sqlx::query_scalar("select project_id from note_captures where id = 'ncap_1'").fetch_one(db).await.unwrap();
    check.observe("capture project after the move", None, (200, json!(capture)));
    check.finish()
}

/// The worker computers: the list (with the runs each holds leases for),
/// approving, limiting, rejecting and removing one, with the audit entries
/// and the wrapped vault key a refusal deletes.
async fn runtimes(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "runtimes");
    for statement in [
        "insert into runtimes (id, name, token, host, os, arch, machine_id, status, public_key, fingerprint, approval_state, max_concurrent, capabilities, created_at)
         values ('rt_pending', 'Studio', 'tok', 'studio.local', 'darwin', 'arm64', 'm_studio', 'offline',
                 'x25519:ZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXp7fH1-f4CBgoM', 'rtfp-0123-4567', 'pending', null,
                 '{\"harnesses\": [{\"id\": \"claude\", \"name\": \"Claude Code\"}, {\"id\": \"ghost\"}], \"adapters\": [\"claude\", \"ghost\"], \"maxConcurrent\": 5}'::jsonb,
                 now() + interval '1 second'),
                ('rt_named', '', 'tok2', null, null, null, '', 'offline', null, null, 'approved', 2, '{}'::jsonb, now() + interval '2 seconds')",
        // The local runtime reports the machine the test runs on.
        "update runtimes set os = 'darwin', arch = 'arm64' where id = 'rt_local'",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status) values ('lease_rt', 'run_mem', 'rt_parity', 1, now() + interval '1 hour', 'active'),
                ('lease_old', 'run_bare', 'rt_parity', 1, now() - interval '1 hour', 'released')",
        "insert into credential_vaults (id, recovery_wrap) values ('vault_parity', '{}'::jsonb) on conflict do nothing",
        "insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, envelope) values ('vault_parity', 'runtime', 'rt_pending', '{}'::jsonb)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/runtimes", None).await;
    check.same("POST", "/api/runtimes/rt_pending/approve", None).await;
    for body in [
        Some(json!({ "maxConcurrent": 3 })),
        Some(json!({ "maxConcurrent": "4" })),
        Some(json!({ "maxConcurrent": 0 })),
        Some(json!({ "maxConcurrent": 2.5 })),
        Some(json!({ "maxConcurrent": 65 })),
        Some(json!({ "maxConcurrent": "many" })),
        Some(json!({ "maxConcurrent": null })),
        Some(json!({})),
    ] {
        check.same("POST", "/api/runtimes/rt_pending/limit", body).await;
    }
    check.same("POST", "/api/runtimes/rt_missing/limit", Some(json!({ "maxConcurrent": 2 }))).await;
    for decision in ["reject", "approve", "remove"] {
        check.same("POST", &format!("/api/runtimes/rt_named/{decision}"), None).await;
    }
    check.same("POST", "/api/runtimes/rt_pending/reject", None).await;
    let wrapped: i64 = sqlx::query_scalar("select count(*) from credential_vault_recipients where recipient_kind = 'runtime'").fetch_one(db).await.unwrap();
    check.observe("wrapped runtime keys after the refusal", None, (200, json!(wrapped)));
    for decision in ["approve", "reject", "remove"] {
        check.same("POST", &format!("/api/runtimes/rt_missing/{decision}"), None).await;
    }
    let audit: Vec<(String, String, String, String, Value)> = sqlx::query_as(
        "select action, subject_id, subject_label, actor_id, detail from settings_audit where subject_kind = 'runtime' order by created_at, id",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let audit = Value::Array(audit.into_iter().map(|row| json!([row.0, row.1, row.2, row.3, row.4])).collect());
    check.observe("runtime audit entries", None, (200, audit));
    check.finish()
}

/// Settings › Access: the targets agents asked for, the rules, each
/// project's mode, and the audit entries every change writes.
async fn investigations(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "investigations");
    for statement in [
        // No worker is connected here, so none is online (the hub keeps `status` in step with its connections).
        "update runtimes set approval_state = 'approved', removed_at = null, status = 'offline' where id in ('rt_parity', 'rt_pending')",
        "insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, reach, state, approved_by, approved_at, created_at) values
           ('itg_logs', 'proj_notes', 'API logs', 'api logs', 'app', 'rt_parity', 'Why requests fail',
            '{\"logs\": [\"/var/log/api/*.log\", \"  \"], \"process\": \" api \", \"port\": \"8080\", \"dataDir\": \"\"}'::jsonb,
            'computer', 'approved', 'local-user', now() - interval '1 day', now() - interval '3 hours'),
           ('itg_db', 'proj_other', 'Database', 'database', 'system', 'rt_gone', '', '{\"grantId\": \"agr_1\", \"environment\": \"prod\", \"envVar\": \"DATABASE_URL\", \"port\": 70000}'::jsonb,
            'project', 'awaiting_approval', null, null, now() - interval '2 hours'),
           ('itg_cp', 'proj_notes', 'Control plane', 'control plane', 'control_plane', 'rt_parity', '', '{\"cwd\": \"/srv\"}'::jsonb,
            'weird', 'declined', null, null, now() - interval '1 hour'),
           ('itg_old', 'proj_notes', 'Old', 'old', 'mystery', 'rt_parity', '', '\"not an object\"'::jsonb, 'computer', 'revoked', null, null, now())",
        "insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by, created_at) values
           ('irl_user', 'user', 'allow', 'Run(git status)', null, null, null, 'settings', 'local-user', now() - interval '2 days'),
           ('irl_proj', 'project', 'deny', 'Read(~/.ssh/**)', 'proj_notes', 'rt_parity', 'rt_parity', 'approval', 'local-user', now() - interval '1 day'),
           ('irl_comp', 'computer', 'ask', 'Fetch(https://example.com)', null, 'rt_gone', 'rt_gone', 'settings', null, now() - interval '1 hour')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/investigations", None).await;
    for (path, body) in [
        ("/api/investigations/targets/itg_logs", json!({ "reach": "project" })),
        ("/api/investigations/targets/itg_logs", json!({ "reach": "everywhere" })),
        ("/api/investigations/targets/itg_logs", json!({})),
        ("/api/investigations/targets/itg_old", json!({ "reach": "computer" })),
        ("/api/investigations/targets/itg_missing", json!({ "reach": "computer" })),
    ] {
        check.same("POST", path, Some(body)).await;
    }
    check.same("POST", "/api/investigations/targets/itg_db/revoke", None).await;
    check.same("POST", "/api/investigations/targets/itg_missing/revoke", None).await;
    let added = check
        .same("POST", "/api/investigations/rules", Some(json!({ "level": "project", "behavior": "allow", "pattern": "  Run(npm test)  ", "projectId": "proj_notes", "runtimeId": "rt_parity" })))
        .await;
    for body in [
        json!({ "level": "user", "behavior": "ask", "pattern": "Read(/tmp/**)" }),
        json!({ "level": "project", "behavior": "allow", "pattern": "Run(ls)" }),
        json!({ "level": "computer", "behavior": "allow", "pattern": "Run(ls)", "projectId": "proj_notes" }),
        json!({ "level": "team", "behavior": "allow", "pattern": "Run(ls)" }),
        json!({ "level": "user", "behavior": "maybe", "pattern": "Run(ls)" }),
        json!({ "level": "user", "behavior": "allow", "pattern": "rm -rf /" }),
        json!({}),
    ] {
        check.same("POST", "/api/investigations/rules", Some(body)).await;
    }
    let new_rule = added["id"].as_str().map(str::to_string).unwrap_or_default();
    for (id, reach) in [
        (new_rule.as_str(), "project"),
        (new_rule.as_str(), "computer"),
        ("irl_user", "computer"),
        ("irl_comp", "project"),
        ("irl_proj", "project"),
        ("irl_proj", "planet"),
        ("irl_missing", "project"),
    ] {
        check.same("POST", &format!("/api/investigations/rules/{id}"), Some(json!({ "reach": reach }))).await;
    }
    check.same("POST", "/api/investigations/rules/irl_user/revoke", None).await;
    check.same("POST", "/api/investigations/rules/irl_user/revoke", None).await;
    for body in [
        json!({ "projectId": "proj_notes", "mode": "acceptReads" }),
        json!({ "projectId": "proj_notes", "mode": "yolo" }),
        json!({ "projectId": "nope", "mode": "bypass" }),
        json!({ "mode": "ask" }),
    ] {
        check.same("POST", "/api/investigations/mode", Some(body)).await;
    }
    check.same("GET", "/api/investigations", None).await;
    let audit: Vec<(String, String, String, String, String, Value)> = sqlx::query_as(
        "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit
          where action like 'investigation.%' order by created_at, id",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let audit = Value::Array(audit.into_iter().map(|row| json!([row.0, row.1, row.2, row.3, row.4, row.5])).collect());
    check.observe("investigation audit entries", None, (200, audit));
    check.finish()
}

/// Settings reads: the accounts across harnesses, the vault, and the vault
/// settings screen with its devices, computers and audit ledger.
async fn vault(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "vault");
    check.same("GET", "/api/vault", None).await;
    check.same("GET", "/api/accounts", None).await;
    let wrap = "{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}";
    for statement in [
        format!("insert into credential_vaults (id, recovery_wrap, created_at, updated_at) values ('vault_install', '{wrap}'::jsonb, now() - interval '1 day', now())"),
        "insert into harness_profiles (id, harness_id, name, source_path, credential_rejected_at, created_at) values
           ('prof_claude', 'claude', 'Work', null, null, now() - interval '3 days'),
           ('prof_refused', 'claude', 'Personal', null, now() - interval '1 hour', now() - interval '4 days'),
           ('prof_local', 'codex', 'Imported', '/Users/me/.codex', null, now() - interval '2 days'),
           ('prof_empty', 'opencode', 'Nothing yet', '', null, now() - interval '1 day'),
           ('prof_sub', 'codex', 'Subscription', null, null, now())".to_string(),
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext, created_at, updated_at, last_used_at) values
           ('hcred_1', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb, now() - interval '3 days', now() - interval '2 days', now() - interval '1 hour'),
           ('hcred_2', 'prof_refused', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb, now() - interval '4 days', now() - interval '4 days', null),
           ('hcred_odd', 'prof_local', 'codex', 'not_a_known_kind', 'vault_install', '{}'::jsonb, now(), now(), null)".to_string(),
        "insert into broker_accounts (id, harness_id, display_name, account_id, plan_type, status, vault_id, token_endpoint, client_id, profile_id, revoked_at, created_at) values
           ('brk_sub', 'codex', 'Me', 'acct_1', 'plus', 'active', 'vault_install', 'https://x', 'c', 'prof_sub', null, now() - interval '2 days'),
           ('brk_old', 'codex', '', 'acct_2', null, 'needs_reconnect', 'vault_install', 'https://x', 'c', null, null, now() - interval '1 day'),
           ('brk_gone', 'grok', 'Gone', 'acct_3', null, 'revoked', 'vault_install', 'https://x', 'c', null, now() - interval '1 day', now()),
           ('brk_ancient', 'grok', 'Ancient', 'acct_4', null, 'revoked', 'vault_install', 'https://x', 'c', null, now() - interval '30 days', now())".to_string(),
        "update runtimes set status = 'offline', host = 'studio.home', machine_id = 'mach_studio',
                capabilities = '{\"harnesses\": [{\"id\": \"claude\", \"name\": \"Claude Code\", \"installed\": true, \"status\": \"ready\", \"signedIn\": false},
                                                {\"id\": \"codex\", \"name\": \"Codex CLI\", \"installed\": true, \"status\": \"ready\", \"signedIn\": false},
                                                {\"id\": \"opencode\", \"name\": \"OpenCode\", \"installed\": true, \"status\": \"broken\"}]}'::jsonb
          where id = 'rt_pending'".to_string(),
        "update client_devices set last_seen = now() - interval '1 minute', host = 'Studio.local', machine_id = 'mach_studio'".to_string(),
        "insert into client_devices (id, name, public_key, fingerprint, approval_state, last_seen, created_at)
           values ('cdev_old', '', 'x25519:KCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4_QEFCQ0RFRkc', 'rtfp-old', 'approved', now() - interval '1 hour', now() - interval '1 day')".to_string(),
        "insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values
           ('vault_install', 'runtime', 'rt_pending', 'rtfp-0123-4567', '{}'::jsonb),
           ('vault_install', 'device', 'cdev_old', 'rtfp-stale', '{}'::jsonb)".to_string(),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/vault", None).await;
    check.same("GET", "/api/accounts", None).await;
    check.same("GET", "/api/vault/settings", None).await;
    check.finish()
}

/// The capture tray: the recent captures (bounded, newest first, with the
/// stored routing and candidates read leniently), one capture, and
/// acknowledging one.
async fn note_captures(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "note-captures");
    for statement in [
        "insert into note_captures (id, title, body, status, created_at, updated_at)
           select 'ncap_old' || n, '', 'Old capture ' || n, 'pending', now() - make_interval(days => n), now() - make_interval(days => n)
             from generate_series(1, 30) as n",
        "insert into note_captures (id, title, body, status, project_id, project_note_id, route_basis, route_confidence, route_shorthand,
                                    reason, candidates, filed_at, created_at, updated_at) values
           ('ncap_filed', 'Search', '# Search\nFind notes **by title**.', 'filed', 'proj_notes', 'pnote_search', 'shorthand', 1, '#notes',
            'Matched #notes.', '[]'::jsonb, now() - interval '1 minute', now() - interval '2 minutes', now() - interval '1 minute')",
        "insert into note_captures (id, title, body, status, route_basis, route_confidence, reason, candidates, created_at, updated_at) values
           ('ncap_unsure', '', 'Could be either project.', 'needs_project', 'content', 0.450, 'The note could point to more than one project.',
            '[{\"projectId\": \"proj_notes\", \"projectName\": \"Notes\", \"score\": 4, \"reason\": \"name\"},
              {\"project_id\": \"proj_other\", \"project_name\": \"Other\", \"score\": \"2.5\"},
              {\"projectName\": \"No id\"}, \"not an object\", null, {\"projectId\": 7, \"score\": \"many\"}]'::jsonb,
            now() - interval '3 minutes', now() - interval '3 minutes')",
        "insert into note_captures (id, title, body, status, route_basis, error, candidates, created_at, updated_at) values
           ('ncap_failed', 'Broken', 'Routing failed.', 'failed', 'guess', 'The router crashed.', '{\"not\": \"a list\"}'::jsonb,
            now() - interval '4 minutes', now() - interval '4 minutes')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/note-captures", None).await;
    for id in ["ncap_filed", "ncap_unsure", "ncap_failed", "ncap_old30", "ncap_missing"] {
        check.same("GET", &format!("/api/note-captures/{id}"), None).await;
    }
    for payload in [json!({ "captureId": "ncap_unsure" }), json!({ "captureId": "ncap_missing" }), json!({ "captureId": "" }), json!({})] {
        check.same("POST", "/api/commands", Some(command("note.capture.ack", payload))).await;
    }
    check.same("GET", "/api/note-captures/ncap_unsure", None).await;
    check.finish()
}

/// Skipping a ticket's design gate: only a feature its design still blocks
/// can be skipped, once, with a reason.
async fn project_task_commands(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "project-task-commands");
    for statement in [
        "insert into project_tasks (id, project_id, title, kind) values
           ('ptask_blocked', 'proj_notes', 'Blocked feature', 'feature'),
           ('ptask_free', 'proj_notes', 'No design', 'feature'),
           ('ptask_cancelled', 'proj_notes', 'Design cancelled', 'feature'),
           ('ptask_approved', 'proj_notes', 'Design approved', 'feature'),
           ('ptask_pinned', 'proj_notes', 'Spec pinned on the review', 'feature'),
           ('ptask_specced', 'proj_notes', 'Spec attached', 'feature'),
           ('ptask_reviewing', 'proj_notes', 'Design in review', 'feature')",
        "update project_tasks set design_spec_version_id = 'dver_1' where id = 'ptask_specced'",
        "insert into project_tasks (id, project_id, title, kind, status, design_for_task_id) values
           ('ptask_d_blocked', 'proj_notes', 'Design: blocked', 'design', 'planned', 'ptask_blocked'),
           ('ptask_d_cancelled', 'proj_notes', 'Design: cancelled', 'design', 'cancelled', 'ptask_cancelled'),
           ('ptask_d_approved', 'proj_notes', 'Design: approved', 'design', 'planned', 'ptask_approved'),
           ('ptask_d_pinned', 'proj_notes', 'Design: pinned', 'design', 'planned', 'ptask_pinned'),
           ('ptask_d_specced', 'proj_notes', 'Design: specced', 'design', 'planned', 'ptask_specced'),
           ('ptask_d_reviewing', 'proj_notes', 'Design: reviewing', 'design', 'planned', 'ptask_reviewing')",
        "insert into design_reviews (id, project_id, project_task_id, design_for_task_id, title, brief, mode, status, pinned_spec_version_id) values
           ('drev_approved', 'proj_notes', 'ptask_d_approved', 'ptask_approved', 'x', 'x', 'ui', 'approved', null),
           ('drev_pinned', 'proj_notes', 'ptask_d_pinned', null, 'x', 'x', 'ui', 'in_progress', 'dver_2'),
           ('drev_reviewing', 'proj_notes', null, 'ptask_reviewing', 'x', 'x', 'ui', 'in_progress', null)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let skip = |task: &str, reason: &str| command("projectTask.skipDesign", json!({ "taskId": task, "reason": reason }));
    for payload in [
        skip("ptask_blocked", "  Shipping the copy change first  "),
        skip("ptask_blocked", "again"),
        skip("ptask_free", "x"),
        skip("ptask_cancelled", "x"),
        skip("ptask_approved", "x"),
        skip("ptask_pinned", "x"),
        skip("ptask_specced", "x"),
        skip("ptask_d_blocked", "x"),
        skip("ptask_reviewing", "Reviewed on paper"),
        skip("ptask_missing", "x"),
        skip("ptask_free", "   "),
        command("projectTask.skipDesign", json!({ "taskId": "ptask_free" })),
    ] {
        check.same("POST", "/api/commands", Some(payload)).await;
    }
    let skipped: Vec<(String, Option<String>, Option<String>, bool)> = sqlx::query_as(
        "select id, design_skipped_by, design_skip_reason, design_skipped_at is not null from project_tasks
          where id in ('ptask_blocked', 'ptask_free', 'ptask_cancelled', 'ptask_approved', 'ptask_pinned', 'ptask_specced', 'ptask_reviewing', 'ptask_d_blocked')
          order by id",
    )
    .fetch_all(db)
    .await
    .unwrap();
    check.observe("the skips stored", None, (200, json!(skipped)));
    check.finish()
}

/// What a project can run for a design review, from the online runtimes and
/// the project's harness policy.
async fn design_capabilities(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "design-capabilities");
    sqlx::query("insert into projects (id, name, slug, configuration) values ('proj_design', 'Design', 'design', '{\"allowedHarnesses\": [\"codex\"]}'::jsonb)")
        .execute(db)
        .await
        .unwrap();
    for query in ["", "?projectId=", "?projectId=%20%20", "?projectId=nope", "?projectId=%20proj_notes%20", "?projectId=proj_other", "?projectId=proj_design"] {
        check.same("GET", &format!("/api/design/capabilities{query}"), None).await;
    }
    sqlx::query("delete from projects where id = 'proj_design'").execute(db).await.unwrap();
    check.finish()
}

/// Every harness in effect, with each runtime's report overlaid and the
/// accounts set up for it. The rows it seeds are removed afterwards.
async fn harnesses(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "harnesses");
    check.same("GET", "/api/harnesses", None).await;
    let online = json!({
        "adapters": ["claude"],
        "harnesses": [
            { "id": "claude", "name": "Claude Code", "installed": true, "status": "ready", "path": "/bin/claude", "others": [], "version": "1.0",
              "adapter": "claude", "detail": "ok", "homepage": "https://claude.ai", "checkedAt": "2026-12-01T00:00:00.000Z",
              "models": { "status": "ok", "models": ["sonnet"] }, "extra": "kept" },
            { "id": "codex", "status": "broken", "detail": "bad" },
        ],
        "instances": [
            { "id": "claude-default", "harnessId": "claude", "name": "", "account": " Me@Example.com  ", "configPath": null,
              "usage": { "status": "ok", "allowance": "windowed", "fetchedAt": "2026-12-01T00:00:00.000Z",
                         "windows": [{ "key": "5h", "label": "", "usedPercent": 140, "resetsAt": "2026-12-01T05:00:00.000Z", "unlimited": true }, { "key": "" }] } },
            { "id": "claude-work", "harnessId": "claude", "name": "Work dir", "configPath": "/Users/me/.claude-work/", "usage": { "status": "weird", "allowance": "weekly" } },
            { "id": "codex-local", "harnessId": "codex", "configPath": "/Users/me/.codex/", "usage": null },
            { "id": "claude-default", "harnessId": "claude", "name": "Duplicate" },
            { "id": "ghost-1", "harnessId": "ghost" },
        ],
        "configCandidates": [
            { "harnessId": "codex", "path": "/Users/me/.codex", "label": "Codex", "kind": "dir", "files": 3 },
            { "harnessId": "claude", "path": "/Users/me/.claude", "label": "Claude", "kind": "dir", "files": 2 },
            { "harnessId": "claude", "path": "/Users/me/.claude", "label": "Again", "kind": "dir", "files": 9 },
        ],
        "credentialProfiles": { "prof_claude": { "ready": true }, "prof_refused": { "ready": false, "detail": "bad key" }, "junk": 5 },
        "profileUsage": {
            "prof_claude": { "status": "ok", "allowance": "weekly", "windows": [], "fetchedAt": "2026-12-01T01:00:00.000Z" },
            "prof_sub": { "status": "error", "detail": "boom" },
        },
        "sandbox": { "id": "openshell", "name": "OpenShell", "installed": false, "status": "missing", "path": null, "version": null,
                     "gateway": null, "detail": "", "homepage": "https://openshell.dev", "checkedAt": "2026-12-01T00:00:00.000Z" },
    });
    let offline = json!({
        "harnesses": [
            { "id": "claude", "status": "broken", "detail": "stale" },
            { "id": "codex", "name": "Codex CLI", "status": "ready", "models": { "status": "ok", "models": ["gpt-5"] } },
        ],
        "instances": [{ "id": "codex-off", "harnessId": "codex", "name": "Off", "account": "x", "usage": { "status": "ok", "allowance": "total", "windows": [] } }],
        "profileUsage": { "prof_claude": { "status": "ok", "allowance": "weekly", "windows": [], "fetchedAt": "2026-12-02T00:00:00.000Z" } },
    });
    sqlx::query(
        "insert into runtimes (id, name, token, status, capabilities, created_at) values
           ('rt_harn_on', 'On', 'tok_on', 'online', $1, now() + interval '1 day'),
           ('rt_harn_off', 'Off', 'tok_off', 'offline', $2, now() + interval '2 days')",
    )
    .bind(&online)
    .bind(&offline)
    .execute(db)
    .await
    .unwrap();
    for statement in [
        "insert into harness_profiles (id, harness_id, name, source_path, created_at) values ('prof_work', 'claude', 'Work folder', '/Users/me/.claude-work', now() + interval '1 day')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values ('hcred_work', 'prof_work', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/harnesses", None).await;
    for statement in ["delete from runtimes where id in ('rt_harn_on', 'rt_harn_off')", "delete from harness_profiles where id = 'prof_work'"] {
        sqlx::query(statement).execute(db).await.unwrap();
    }
    check.finish()
}

/// Creating, editing and deleting harness profiles, with every refusal.
async fn harness_commands(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "harness-commands");
    let mut created = Vec::new();
    for payload in [
        json!({ "harnessId": "claude", "name": "  Bypass  ", "settings": { "permissionMode": "bypassPermissions", "allowedTools": "Edit", "openshell": "true" } }),
        json!({ "harnessId": "claude", "name": "Bypass" }),
        json!({ "harnessId": "nope", "name": "X" }),
        json!({ "harnessId": "claude", "name": "   " }),
        json!({ "harnessId": "claude", "name": "Bad", "settings": { "permissionMode": "yolo" } }),
        json!({ "harnessId": "claude", "name": "Old", "settings": { "permissionMode": "manual", "approvalPolicy": "never", "openshell": 1 } }),
        json!({ "harnessId": "claude", "name": "Typo", "settings": { "modle": "x", "other": "y" } }),
        json!({ "harnessId": "codex", "name": format!("{}é", "n".repeat(85)) }),
        json!({ "harnessId": "codex" }),
        json!({ "harnessId": "codex", "name": "Settings", "settings": { "model": ["a", "b"], "extraArgs": { "x": 1 }, "openshellImage": "" } }),
    ] {
        let (status, answer) = check.call("POST", "/api/commands", Some(command("harness.profile.create", payload))).await;
        if status == 200 {
            created.push(id_of(&answer, "/result/profile/id"));
        }
    }
    let first = created[0].clone();
    for (profile, settings) in [
        (first.as_str(), json!({ "allowedTools": 5, "openshell": true, "skipPermissions": true })),
        (first.as_str(), json!({ "permissionMode": "auto" })),
        (first.as_str(), json!({ "permissionMode": "nope" })),
        ("prof_missing", json!({})),
        ("prof_claude", json!({})),
    ] {
        check.same("POST", "/api/commands", Some(command("harness.profile.update", json!({ "profileId": profile, "settings": settings })))).await;
    }
    check.same("POST", "/api/commands", Some(command("harness.profile.update", json!({ "profileId": first })))).await;
    for profile in created.iter().chain(created.iter().take(1)) {
        check.same("POST", "/api/commands", Some(command("harness.profile.delete", json!({ "profileId": profile })))).await;
    }
    check.same("POST", "/api/commands", Some(command("harness.profile.delete", json!({})))).await;
    check.finish()
}

/// A project's applications and its model-routing settings.
async fn project_commands(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "project-commands");
    for statement in [
        "insert into projects (id, name, slug, configuration) values ('proj_apps', 'Apps', 'apps', '{\"applications\": [{\"id\": \"legacy\", \"name\": \"Legacy\"}, \"junk\"], \"keep\": 1}'::jsonb)",
        "insert into repos (id, project_id, name, mirror_path) values ('repo_apps', 'proj_apps', 'apps', '/tmp/apps.git'), ('repo_elsewhere', 'proj_notes', 'notes', '/tmp/notes.git')",
        "insert into project_tasks (id, project_id, title, application_id) values ('ptask_apps', 'proj_apps', 'Uses legacy', 'legacy')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let p = "proj_apps";
    for payload in [
        json!({ "projectId": p, "name": "Web App" }),
        json!({ "projectId": p, "name": "web app" }),
        json!({ "projectId": p, "name": "  Admin  ", "repoId": "repo_apps" }),
        json!({ "projectId": p, "name": "Elsewhere", "repoId": "repo_elsewhere" }),
        json!({ "projectId": "nope", "name": "X" }),
        json!({ "projectId": p, "applicationId": "web-app", "name": "Website", "repoId": "repo_apps" }),
        json!({ "projectId": p, "applicationId": "web-app", "name": "ADMIN" }),
        json!({ "projectId": p, "applicationId": "ghost", "name": "X" }),
        json!({ "projectId": p, "applicationId": "admin", "repoId": null }),
        json!({ "projectId": p }),
        json!({ "projectId": p, "name": "!!!" }),
        json!({ "projectId": p, "applicationId": "legacy", "remove": true }),
        json!({ "projectId": p, "name": "" }),
    ] {
        check.same("POST", "/api/commands", Some(command("project.application.save", payload))).await;
    }
    let task: Option<String> = sqlx::query_scalar("select application_id from project_tasks where id = 'ptask_apps'").fetch_one(db).await.unwrap();
    check.observe("the removed application's ticket", None, (200, json!(task)));
    let stored: Value = sqlx::query_scalar("select configuration from projects where id = 'proj_apps'").fetch_one(db).await.unwrap();
    check.observe("the stored configuration", None, (200, stored));
    for payload in [
        json!({ "projectId": p, "autoRouteModels": false }),
        json!({ "projectId": p, "jevApiKey": "  a-project-key  " }),
        json!({ "projectId": p, "autoRouteModels": true, "jevApiKey": "second" }),
        json!({ "projectId": p, "jevApiKey": null }),
        json!({ "projectId": p, "jevApiKey": "" }),
        json!({ "projectId": p }),
        json!({ "projectId": "nope" }),
        json!({ "projectId": p, "autoRouteModels": "no" }),
    ] {
        check.same("POST", "/api/commands", Some(command("project.routing.save", payload))).await;
    }
    let jev: i64 = sqlx::query_scalar("select count(*) from project_integrations where project_id = 'proj_apps' and provider = 'jev'").fetch_one(db).await.unwrap();
    check.observe("the project's Jev keys", None, (200, json!(jev)));
    for statement in ["delete from repos where id = 'repo_elsewhere'", "delete from projects where id = 'proj_apps'"] {
        sqlx::query(statement).execute(db).await.unwrap();
    }
    check.finish()
}

/// A workstream's events, a page at a time from the newest.
async fn workstream_events(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "workstream-events");
    for statement in [
        "insert into workstreams (id, project_id, title, branch) values ('ws_events', 'proj_notes', 'Events', 'events')",
        "insert into events (seq, workstream_id, run_id, type, payload, actor_id, created_at) values
           (900001, 'ws_events', null, 'workstream.created', '{\"goal\": \"Ship it\"}', 'local-user', '2026-11-01T00:00:00Z'),
           (900002, 'ws_events', 'run_ev', 'run.progress', '{\"message\": \"half\"}', 'worker', '2026-11-01T00:01:00Z'),
           (900003, 'ws_other', null, 'user.message', '{\"text\": \"elsewhere\"}', 'local-user', '2026-11-01T00:02:00Z'),
           (900004, 'ws_events', 'run_ev', 'tool.call', '{\"args\": {\"a\": 1}, \"output\": \"ok\"}', 'worker', '2026-11-01T00:03:00Z'),
           (900005, 'ws_events', 'run_ev', 'run.completed', '{\"summary\": \"done\"}', 'worker', '2026-11-01T00:04:00.123Z')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    for query in [
        "", "?limit=2", "?limit=2&before=900004", "?before=900002", "?before=", "?before=abc&limit=abc", "?limit=0", "?limit=99999",
        "?before=-3", "?before=900004.9&limit=1.7", "?limit=%201%20",
    ] {
        check.same("GET", &format!("/api/workstreams/ws_events/events{query}"), None).await;
    }
    check.same("GET", "/api/workstreams/ws_missing/events", None).await;
    sqlx::query("delete from events where seq between 900001 and 900005").execute(db).await.unwrap();
    sqlx::query("delete from workstreams where id = 'ws_events'").execute(db).await.unwrap();
    check.finish()
}

/// Environment access grants: a project's grants, the install-wide inventory
/// with its identity requests and approved writes, and revoking.
async fn access_grants(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "access-grants");
    for statement in [
        r#"insert into workstreams (id, project_id, title, branch) values
             ('ws_access', 'proj_notes', 'Read the production logs', 'access'),
             ('ws_access_other', 'proj_other', 'Check the database', 'access-other')"#,
        r#"insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup_mode, setup, ciphertext, approved_by, approved_at, last_used_at, revoked_at, created_at) values
             ('gnt_ready', 'proj_notes', 'Acme / Production', 'acme-production', 'cloud project', 'autopilot-reader', 'ready', 'both',
              '[{"id": "step_1", "owner": "Repository maintainer", "text": "Merge the PR", "kind": "manual", "done": true},
                {"id": "step_2", "text": "No owner", "kind": "odd", "done": "yes"},
                {"id": 3, "text": "numeric id"}, "not a step", null,
                {"id": "credential", "owner": "Environment administrator", "text": "Store it", "kind": "credential", "done": true}]'::jsonb,
              '{}'::jsonb, 'local-user', now() - interval '2 days', now() - interval '1 hour', null, now() - interval '3 days'),
             ('gnt_pending', 'proj_other', 'Database', 'database', 'postgres', 'reader', 'setup_pending', 'manual',
              to_jsonb('[{"id": "credential", "owner": "Admin", "text": "Store it", "kind": "credential", "done": false}]'::text),
              null, 'someone', now() - interval '1 day', null, null, now() - interval '2 days'),
             ('gnt_await', 'proj_notes', 'Staging', 'staging', 'cluster', 'autopilot-staging', 'awaiting_identity', 'pull_request', '{}'::jsonb,
              null, null, null, null, null, now() - interval '1 day'),
             ('gnt_gone', 'proj_orphan', 'Old', 'old', 'api', 'old-bot', 'revoked', 'manual', '[]'::jsonb,
              null, null, null, null, now() - interval '5 hours', now() - interval '6 hours'),
             ('gnt_odd', 'proj_notes', 'Odd', 'odd', 'thing', 'odd-bot', 'mystery', 'sideways', '[]'::jsonb,
              null, null, null, null, null, now() - interval '6 hours')"#,
        r#"insert into approvals (id, workstream_id, action, scope, status, requested_at, resolved_at, resolved_by) values
             ('apv_id_ready', 'ws_access', 'access_identity', '{"grantId": "gnt_ready", "explanation": "  Read the request logs  "}', 'approved', now() - interval '3 days', now() - interval '2 days', 'local-user'),
             ('apv_id_await', 'ws_access', 'access_identity', '{"grantId": "gnt_await", "explanation": "   "}', 'pending', now() - interval '20 hours', null, null),
             ('apv_id_await_old', 'ws_access', 'access_identity', '{"grantId": "gnt_await", "explanation": "An older review"}', 'denied', now() - interval '10 hours', now() - interval '9 hours', 'local-user'),
             ('apv_id_pending', 'ws_access_other', 'access_identity', to_jsonb('{"grantId": "gnt_pending", "explanation": "Scope stored as text"}'::text), 'approved', now() - interval '2 days', now() - interval '1 day', 'someone'),
             ('apv_write_1', 'ws_access', 'access_write', '{"grantId": "gnt_ready", "operation": "restart api", "target": "api-1"}', 'approved', now() - interval '2 hours', now() - interval '1 hour', 'local-user'),
             ('apv_write_2', 'ws_access', 'access_write', '{"grantId": "gnt_ready", "target": 3}', 'approved', now() - interval '3 hours', null, null),
             ('apv_write_open', 'ws_access', 'access_write', '{"grantId": "gnt_ready", "operation": "drop table", "target": "db"}', 'pending', now() - interval '30 minutes', null, null),
             ('apv_write_denied', 'ws_access', 'access_write', '{"grantId": "gnt_ready", "operation": "scale", "target": "api"}', 'denied', now() - interval '40 minutes', now(), 'local-user'),
             ('apv_followup', 'ws_access', 'access_followup', '{"grantId": "gnt_ready", "next": "verify_setup"}', 'pending', now(), null, null),
             ('apv_numeric', 'ws_access', 'access_identity', '{"grantId": 42}', 'pending', now(), null, null),
             ('apv_none', 'ws_access', 'access_write', '[1, 2]', 'approved', now(), now(), 'local-user')"#,
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    for query in ["", "?projectId=%20%20", "?projectId=proj_notes", "?projectId=%20proj_other%20", "?projectId=proj_orphan", "?projectId=nope"] {
        check.same("GET", &format!("/api/access-grants{query}"), None).await;
    }
    check.same("GET", "/api/access-inventory", None).await;
    check.same("POST", "/api/access-grants/gnt_ready/revoke", None).await;
    check.same("POST", "/api/access-grants/gnt_ready/revoke", None).await;
    check.same("POST", "/api/access-grants/gnt_gone/revoke", None).await;
    check.same("POST", "/api/access-grants/gnt_missing/revoke", None).await;
    check.same("GET", "/api/access-inventory", None).await;
    let ciphertext: Option<Value> = sqlx::query_scalar("select ciphertext from access_grants where id = 'gnt_ready'").fetch_one(db).await.unwrap();
    check.observe("revoked ciphertext", None, (200, json!(ciphertext)));
    let audit: Vec<(String, String, String, String, String, Value)> = sqlx::query_as(
        "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit
          where action like 'access.%' order by created_at, id",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let audit = Value::Array(audit.into_iter().map(|row| json!([row.0, row.1, row.2, row.3, row.4, row.5])).collect());
    check.observe("access audit entries", None, (200, audit));
    check.finish()
}

/// The credential broker in Settings (its read, the sealed vault key,
/// connecting, reconnecting and revoking accounts, billing evidence), a
/// project's vault and the vault-key rotation read, with the ledger entries
/// and the refresh lineage each write ends.
async fn broker(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "broker");
    let ciphertext = |text: &str| json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "ciphertext": text });
    let sealed = json!({ "v": 1, "alg": "x25519-xsalsa20-poly1305-sealedbox", "ephemeralPublicKey": "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", "ciphertext": "c2VhbGVk" });
    let valid = ciphertext("Y2lwaGVy").to_string();
    for statement in [
        format!("update harness_credentials set ciphertext = '{valid}'::jsonb where id = 'hcred_1'"),
        format!("update broker_accounts set ciphertext = '{valid}'::jsonb where id in ('brk_sub', 'brk_gone')"),
        "insert into repos (id, project_id, name, mirror_path, sort_order, created_at) values
           ('repo_web', 'proj_notes', 'web', '/tmp/web', 1, now() - interval '1 day'),
           ('repo_api', 'proj_notes', 'api', '/tmp/api', 0, now())".to_string(),
        format!(
            "insert into project_vault_files (id, project_id, repo_id, rel_path, vault_id, ciphertext, size, sha256, mode, source_machine, created_at, updated_at) values
               ('pvf_env', 'proj_notes', 'repo_web', '.env', 'vault_install', '{valid}'::jsonb, 12, '{sha}', 384, 'mach_studio', now() - interval '1 hour', now()),
               ('pvf_local', 'proj_notes', 'repo_api', 'config/local.json', 'vault_install', '{{}}'::jsonb, 3, '{sha}', 420, '', now(), now()),
               ('pvf_lost', 'proj_notes', 'repo_api', '.env', 'vault_install', '{valid}'::jsonb, 5, '{sha}', 384, 'mach_gone', now(), now())",
            sha = "a".repeat(64)
        ),
        "insert into repo_local_sources (repo_id, machine_id, path, created_at) values
           ('repo_web', 'mach_studio', '/Users/me/web', now() - interval '1 hour'),
           ('repo_web', 'mach_other', '/Users/other/web', now() - interval '1 hour'),
           ('repo_api', 'mach_gone', '/srv/api', now())".to_string(),
        "insert into client_devices (id, name, host, public_key, fingerprint, approval_state, machine_id)
           values ('cdev_other', '  ', 'Laptop.local', 'x25519:MDEyMzQ1Njc4OTo7PD0-P0BBQkNERUZHSElKS0xNTk8', 'rtfp-other', 'approved', 'mach_other')".to_string(),
        format!(
            "insert into access_grants (id, project_id, environment, environment_key, kind, identity, ciphertext) values
               ('agr_ok', 'proj_notes', 'Production', 'production', 'database', 'reader', '{valid}'::jsonb),
               ('agr_bad', 'proj_notes', 'Staging', 'staging', 'database', 'reader', '{{\"v\": 2}}'::jsonb)"
        ),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/broker/settings", None).await;
    check.same("GET", "/api/vault/rotation", None).await;
    check.same("GET", "/api/projects/proj_notes/vault", None).await;
    check.same("GET", "/api/projects/proj_other/vault", None).await;
    check.same("GET", "/api/projects/proj_missing/vault", None).await;

    for body in [
        None,
        Some(json!({ "envelope": { "v": 1 } })),
        Some(json!({ "envelope": sealed, "fingerprint": 42 })),
        Some(json!({ "envelope": sealed, "fingerprint": format!("  bkfp-{}  ", "f".repeat(300)) })),
    ] {
        check.same("POST", "/api/broker/vault-key", body).await;
    }

    sqlx::query("insert into harness_profiles (id, harness_id, name) values ('prof_grok', 'grok', 'Grok work')").execute(db).await.unwrap();
    for body in [
        json!({}),
        json!({ "harnessId": "claude", "accountId": "a", "ciphertext": ciphertext("Y2lwaGVy") }),
        json!({ "harnessId": "codex", "accountId": "   ", "ciphertext": ciphertext("Y2lwaGVy") }),
        json!({ "harnessId": "codex", "accountId": "acct_new", "ciphertext": { "v": 1 } }),
        json!({ "harnessId": "codex", "accountId": "acct_new", "ciphertext": ciphertext("Y2lwaGVy"), "profileId": "prof_grok" }),
        json!({ "harnessId": "codex", "accountId": "acct_new", "ciphertext": ciphertext("Y2lwaGVy"), "profileId": "prof_missing" }),
    ] {
        check.same("POST", "/api/broker/accounts", Some(body)).await;
    }
    let grok = check
        .same(
            "POST",
            "/api/broker/accounts",
            Some(json!({
                "harnessId": "grok", "accountId": "  acct_grok  ", "ciphertext": ciphertext("Z3Jvaw"), "profileId": " prof_grok ",
                "displayName": format!("  {}  ", "Grök ".repeat(30)), "planType": "  ", "tokenEndpoint": "https://grok.example/token", "clientId": 7,
            })),
        )
        .await;
    let grok = id_of(&grok, "/account/id");
    let codex = check
        .same("POST", "/api/broker/accounts", Some(json!({ "harnessId": "codex", "accountId": "acct_new", "ciphertext": ciphertext("Y29kZXg"), "planType": "pro" })))
        .await;
    let codex = id_of(&codex, "/account/id");
    for statement in [
        format!("insert into broker_refresh_leases (account_id, owner_id, generation, expires_at) values ('{codex}', 'broker_owner_x', 1, now() + interval '1 minute')"),
        format!("insert into broker_refresh_attempts (id, account_id, owner_id, generation_before) values ('bratt_1', '{codex}', 'broker_owner_x', 1)"),
        format!("update broker_accounts set status = 'needs_reconnect', status_reason = 'refresh_token_reused' where id = '{codex}'"),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/broker/settings", None).await;
    // Enrolling the same vendor account again is a reconnect of the same row.
    check
        .same("POST", "/api/broker/accounts", Some(json!({ "harnessId": "codex", "accountId": "acct_new", "ciphertext": ciphertext("YWdhaW4"), "displayName": "Again" })))
        .await;

    check.same("POST", &format!("/api/broker/accounts/{grok}/reconnect"), Some(json!({ "ciphertext": ciphertext("bmV3") }))).await;
    check
        .same(
            "POST",
            &format!("/api/broker/accounts/{codex}/reconnect"),
            Some(json!({ "ciphertext": ciphertext("bmV3"), "displayName": null, "planType": "team", "oauthScope": "openid" })),
        )
        .await;
    check.same("POST", &format!("/api/broker/accounts/{codex}/reconnect"), Some(json!({ "ciphertext": "plain" }))).await;
    check.same("POST", &format!("/api/broker/accounts/{codex}/reconnect"), None).await;
    check.same("POST", "/api/broker/accounts/brk_missing/reconnect", Some(json!({ "ciphertext": ciphertext("bmV3") }))).await;

    check.same("POST", &format!("/api/broker/accounts/{codex}/billing-evidence"), None).await;
    check.same("POST", "/api/broker/accounts/brk_missing/billing-evidence", None).await;
    check.same("POST", &format!("/api/broker/accounts/{grok}/revoke"), None).await;
    check.same("POST", "/api/broker/accounts/brk_old/revoke", None).await;
    check.same("POST", "/api/broker/accounts/brk_missing/revoke", None).await;
    // A revoked account is connected again by enrolling it.
    check.same("POST", "/api/broker/accounts", Some(json!({ "harnessId": "grok", "accountId": "acct_grok", "ciphertext": ciphertext("YmFjaw") }))).await;
    // The rotation read lists accounts by id, so leave one generated id in it.
    check.same("POST", &format!("/api/broker/accounts/{codex}/revoke"), None).await;

    check.same("GET", "/api/broker/settings", None).await;
    check.same("GET", "/api/vault/rotation", None).await;
    let rows: Vec<Value> = sqlx::query_scalar(
        "select json_build_array(account_id, display_name, profile_id, generation, ciphertext, token_endpoint, oauth_scope, client_id,
                access_ciphertext is null, live_billing_tested_at is not null)
           from broker_accounts order by account_id",
    )
    .fetch_all(db)
    .await
    .unwrap();
    check.observe("broker accounts as stored", None, (200, Value::Array(rows)));
    let lineage: Vec<(String, Option<String>)> =
        sqlx::query_as("select outcome, (select owner_id from broker_refresh_leases) from broker_refresh_attempts order by id").fetch_all(db).await.unwrap();
    check.observe("refresh lineage after the reconnect", None, (200, json!(lineage)));
    let sealed_row: Vec<(String, Value, Option<String>)> = sqlx::query_as("select id, envelope, fingerprint from broker_vault_keys").fetch_all(db).await.unwrap();
    check.observe("sealed vault key", None, (200, json!(sealed_row)));
    let audit: Vec<(String, String, String, String, String, Value)> = sqlx::query_as(
        "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit
          where action like 'broker.%' order by created_at, id",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let audit = Value::Array(audit.into_iter().map(|row| json!([row.0, row.1, row.2, row.3, row.4, row.5])).collect());
    check.observe("broker audit entries", None, (200, audit));
    // Later groups were recorded without the rows this one adds.
    for statement in [
        "delete from broker_refresh_attempts where account_id in (select id from broker_accounts where profile_id = 'prof_grok')",
        "delete from broker_refresh_leases where account_id in (select id from broker_accounts where profile_id = 'prof_grok')",
        "delete from broker_accounts where profile_id = 'prof_grok'",
        "delete from harness_profiles where id = 'prof_grok'",
        "delete from access_grants where id in ('agr_ok', 'agr_bad')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.finish()
}

/// Rows a step left behind, as JSON, for `observe`.
async fn rows_json(db: &sqlx::PgPool, sql: &str) -> Value {
    let wrapped = format!("select coalesce(json_agg(r), '[]'::json) from ({sql}) r");
    sqlx::query_scalar::<_, Value>(&wrapped).fetch_one(db).await.unwrap_or_else(|err| panic!("{err}: {sql}"))
}

/// A project's MCPs tab: every server state the list reports (stored and
/// missing credentials, signed-in and signed-out OAuth, a run's error) and
/// rows written leniently by older builds.
async fn project_mcps(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "project-mcps");
    check.same("GET", "/api/projects/nope/mcps", None).await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_mcps', 'MCPs', 'mcps')",
        "insert into project_mcp_servers (id, project_id, name, description, transport, command, args, url, credentials, access, created_at)
           values ('pmcp_stdio', 'proj_mcps', 'Docs', 'Reads the docs', 'stdio', 'npx', '[\"-y\", \"docs-mcp\"]'::jsonb, null,
                   '[{\"envVar\": \"TOKEN\", \"label\": \"API token\"}, {\"envVar\": \"SECRET\", \"label\": \"Secret\"}]'::jsonb,
                   '[\"pm\", \"claude\"]'::jsonb, now() - interval '5 days')",
        "insert into project_mcp_servers (id, project_id, name, transport, url, auth, oauth_client_id, oauth_connected, oauth_expires_at, created_at)
           values ('pmcp_oauth', 'proj_mcps', 'Linear', 'http', 'https://mcp.linear.app/sse', 'oauth', 'cid', true, now() + interval '1 hour', now() - interval '4 days')",
        "insert into project_mcp_servers (id, project_id, name, transport, url, auth, oauth_error, created_at)
           values ('pmcp_signin', 'proj_mcps', 'Notion', 'http', 'https://mcp.notion.com', 'oauth', 'The sign-in was refused', now() - interval '3 days')",
        "insert into project_mcp_servers (id, project_id, name, transport, url, last_error, last_checked_at, created_at)
           values ('pmcp_down', 'proj_mcps', 'Down', 'http', 'https://down.example', 'connection refused', now() - interval '1 hour', now() - interval '2 days')",
        "insert into project_mcp_servers (id, project_id, name, transport, command, args, credentials, access, auth, created_at)
           values ('pmcp_odd', 'proj_mcps', 'Odd', 'stdio', 'run', '[1, \"two\", null]'::jsonb,
                   '[{\"envVar\": \"ONLY\"}, {\"label\": \"no variable\"}, {\"envVar\": \"NUM\", \"label\": 7}, \"x\"]'::jsonb,
                   '\"[\\\"pm\\\"]\"'::jsonb, 'weird', now() - interval '1 day')",
        "insert into project_integrations (id, project_id, provider, name, enabled, config) values
           ('int_tok', 'proj_mcps', 'config', 'mcp:pmcp_stdio:TOKEN', true, '{\"value\": \"t\"}'::jsonb),
           ('int_sec', 'proj_mcps', 'config', 'mcp:pmcp_stdio:SECRET', true, '{\"value\": \"\"}'::jsonb),
           ('int_only', 'proj_mcps', 'config', 'mcp:pmcp_odd:ONLY', false, '{\"value\": \"o\"}'::jsonb),
           ('int_num', 'proj_mcps', 'config', 'mcp:pmcp_odd:NUM', true, '{\"value\": \"n\"}'::jsonb)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("GET", "/api/projects/proj_mcps/mcps", None).await;
    check.finish()
}

/// The `project.mcp.*` commands this server runs and the protected reply's
/// `config.value.*`, with their refusals and what each leaves in the
/// credential store, the request ledger and the PM conversation.
async fn project_mcp_commands(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "project-mcp-commands");
    sqlx::query("insert into projects (id, name, slug) values ('proj_mcpc', 'MCP commands', 'mcpc')").execute(db).await.unwrap();
    let p = "proj_mcpc";
    let save = |extra: Value| {
        let mut payload = json!({ "projectId": p });
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        command("project.mcp.save", payload)
    };
    for body in [
        command("project.mcp.save", json!({ "projectId": "nope", "name": "X", "transport": "stdio", "command": "npx" })),
        save(json!({ "name": "X", "transport": "stdio", "command": "  " })),
        save(json!({ "name": "X", "transport": "http", "url": "ftp://x" })),
        save(json!({ "name": "X", "transport": "stdio", "command": "npx", "auth": "oauth" })),
        save(json!({ "name": "X", "transport": "http", "url": "https://x", "auth": "oauth", "credentials": [{ "envVar": "T", "label": "T" }] })),
        save(json!({ "name": "X", "transport": "stdio", "command": "npx", "credentials": [{ "envVar": "T", "label": "a" }, { "envVar": "T", "label": "b" }] })),
        save(json!({ "name": "X", "transport": "stdio", "command": "npx", "access": ["pm", "ghost", "nobody"] })),
        save(json!({ "transport": "stdio", "command": "npx" })),
        save(json!({ "name": "X", "transport": "stdio", "command": "npx", "credentials": [{ "envVar": "1BAD", "label": "x" }] })),
    ] {
        check.same("POST", "/api/commands", Some(body)).await;
    }
    let docs = check
        .same(
            "POST",
            "/api/commands",
            Some(save(json!({
                "name": " Docs ", "description": " Reads the docs ", "transport": "stdio", "command": " npx ", "args": ["-y", "docs-mcp"],
                "url": "https://ignored.example", "credentials": [{ "envVar": "TOKEN", "label": "API token" }, { "envVar": "SECRET", "label": "Secret" }],
                "access": ["pm", "claude", "pm"], "oauthClientId": "ignored",
            }))),
        )
        .await;
    let docs_id = id_of(&docs, "/result/mcp/id");
    let linear = check
        .same(
            "POST",
            "/api/commands",
            Some(save(json!({ "name": "Linear", "transport": "http", "url": " https://mcp.linear.app/sse ", "auth": "oauth", "oauthClientId": " cid ", "args": ["x"], "command": "x" }))),
        )
        .await;
    let linear_id = id_of(&linear, "/result/mcp/id");
    for body in [
        save(json!({ "name": "DOCS", "transport": "stdio", "command": "npx" })),
        save(json!({ "mcpId": "pmcp_nope", "name": "Gone", "transport": "stdio", "command": "npx" })),
        save(json!({ "mcpId": docs_id, "name": "Linear", "transport": "stdio", "command": "npx" })),
    ] {
        check.same("POST", "/api/commands", Some(body)).await;
    }

    // Credentials are asked for in the PM conversation, which is opened for the first.
    let credential = |mcp: &str, env_var: &str| command("project.mcp.credential", json!({ "projectId": p, "mcpId": mcp, "envVar": env_var }));
    let token = check.same("POST", "/api/commands", Some(credential(&docs_id, "TOKEN"))).await;
    let token_request = id_of(&token, "/result/request/id");
    let conversation = id_of(&token, "/result/request/conversationId");
    for body in [
        credential(&docs_id, "TOKEN"),
        credential(&docs_id, "OTHER"),
        credential("pmcp_nope", "TOKEN"),
        credential(&linear_id, "TOKEN"),
        command("project.mcp.credential", json!({ "projectId": p, "mcpId": docs_id, "envVar": "not valid" })),
    ] {
        check.same("POST", "/api/commands", Some(body)).await;
    }
    let secret = check.same("POST", "/api/commands", Some(credential(&docs_id, "SECRET"))).await;
    let secret_request = id_of(&secret, "/result/request/id");

    // The protected reply stores values and reports only their presence.
    let value = |request: &str, value: &str, scope: &str| command("config.value.save", json!({ "requestId": request, "value": value, "scope": scope }));
    for body in [
        value(&token_request, "   ", "project"),
        value("cfg_nope000000", "x", "project"),
        value(&token_request, "", "project"),
        value(&token_request, "x", "galaxy"),
        value(&token_request, "s3cret", "project"),
        value(&secret_request, "shared", "account"),
    ] {
        check.same("POST", "/api/commands", Some(body)).await;
    }
    check.same("GET", "/api/projects/proj_mcpc/mcps", None).await;
    let stored = "select provider, name, enabled, config->>'value' as value, config->>'setBy' as set_by from project_integrations
                   where project_id = 'proj_mcpc' order by name";
    let account = "select key, value->>'value' as value, value->>'setBy' as set_by from app_settings where key like 'config:mcp:%' order by key";
    check.observe("stored values", None, (200, json!([rows_json(db, stored).await, rows_json(db, account).await])));
    // Moving a value to the other scope removes the old copy.
    check.same("POST", "/api/commands", Some(value(&secret_request, "mine", "project"))).await;
    check.observe("stored values after a move", None, (200, json!([rows_json(db, stored).await, rows_json(db, account).await])));
    for body in [
        command("config.value.revoke", json!({ "requestId": secret_request })),
        command("config.value.revoke", json!({ "requestId": secret_request })),
        command("config.value.revoke", json!({ "requestId": "cfg_nope000000" })),
        command("config.value.revoke", json!({})),
    ] {
        check.same("POST", "/api/commands", Some(body)).await;
    }
    check.observe("stored values after a revoke", None, (200, json!([rows_json(db, stored).await, rows_json(db, account).await])));
    // A credential asked for after an account value exists is reported set.
    sqlx::query("delete from configuration_requests where id = $1").bind(&secret_request).execute(db).await.unwrap();
    sqlx::query("insert into app_settings (key, value) values ($1, '{\"value\": \"acct\", \"setBy\": \"someone\", \"setAt\": \"2026-11-01T00:00:00.000Z\"}'::jsonb)")
        .bind(format!("config:mcp:{docs_id}:SECRET"))
        .execute(db)
        .await
        .unwrap();
    check.same("POST", "/api/commands", Some(credential(&docs_id, "SECRET"))).await;

    // Changing a server: a new way to reach it clears the last report, and a dropped credential leaves the store.
    sqlx::query("update project_mcp_servers set last_error = 'refused', last_checked_at = now() where id = $1").bind(&docs_id).execute(db).await.unwrap();
    let docs_fields = |command_line: &str, credentials: Value| {
        save(json!({ "mcpId": docs_id, "name": "Docs", "transport": "stdio", "command": command_line, "credentials": credentials, "access": ["pm"] }))
    };
    let both = json!([{ "envVar": "TOKEN", "label": "API token" }, { "envVar": "SECRET", "label": "Secret" }]);
    check.same("POST", "/api/commands", Some(docs_fields("npx", both.clone()))).await;
    check.same("POST", "/api/commands", Some(docs_fields("uvx", both))).await;
    check.same("POST", "/api/commands", Some(docs_fields("uvx", json!([{ "envVar": "SECRET", "label": "Secret" }])))).await;
    let ledger = "select request_key, name, purpose, destination, secret, required, requested_scope, status, value_scope, set_by, turn_id
                   from configuration_requests where project_id = 'proj_mcpc' order by created_at, request_key";
    check.observe("requests after a dropped credential", None, (200, rows_json(db, ledger).await));
    check.observe("stored values after a dropped credential", None, (200, rows_json(db, stored).await));

    // An OAuth server's sign-in is forgotten when anything about signing in changes, and on disconnect.
    let sign_in = |id: &str| {
        [
            format!("update project_mcp_servers set oauth_connected = true, oauth_error = null, oauth_expires_at = now() + interval '1 hour' where id = '{id}'"),
            format!(
                "insert into project_integrations (id, project_id, provider, name, config) values ('int_{id}', 'proj_mcpc', 'config', 'mcp:{id}:oauth', '{{\"value\": \"tok\"}}'::jsonb)
                   on conflict (project_id, provider, name) do update set config = excluded.config"
            ),
            format!(
                "insert into project_mcp_oauth_flows (state, project_id, mcp_id, verifier, redirect_uri, client, expires_at)
                   values ('state_{id}', 'proj_mcpc', '{id}', 'v', 'http://localhost/cb', '{{}}'::jsonb, now() + interval '10 minutes')
                   on conflict (state) do nothing"
            ),
        ]
    };
    let oauth_state = format!(
        "select s.oauth_connected, s.oauth_error, s.oauth_expires_at is null as expired,
                (select count(*) from project_integrations i where i.name = 'mcp:' || s.id || ':oauth') as tokens,
                (select count(*) from project_mcp_oauth_flows f where f.mcp_id = s.id) as flows
           from project_mcp_servers s where s.id = '{linear_id}'"
    );
    let linear_fields =
        |client: &str| save(json!({ "mcpId": linear_id, "name": "Linear", "transport": "http", "url": "https://mcp.linear.app/sse", "auth": "oauth", "oauthClientId": client }));
    for statement in sign_in(&linear_id) {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    check.same("POST", "/api/commands", Some(linear_fields("cid"))).await;
    check.observe("sign-in kept by an unchanged save", None, (200, rows_json(db, &oauth_state).await));
    check.same("POST", "/api/commands", Some(linear_fields("other"))).await;
    check.observe("sign-in forgotten by a new client id", None, (200, rows_json(db, &oauth_state).await));
    for statement in sign_in(&linear_id) {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let disconnect = |mcp: &str| command("project.mcp.oauth.disconnect", json!({ "projectId": p, "mcpId": mcp }));
    for body in [disconnect(&docs_id), disconnect("pmcp_nope"), disconnect(&linear_id)] {
        check.same("POST", "/api/commands", Some(body)).await;
    }
    check.observe("sign-in forgotten by a disconnect", None, (200, rows_json(db, &oauth_state).await));

    // Removing deletes the server with its credentials and tokens.
    let remove = |mcp: &str| command("project.mcp.remove", json!({ "projectId": p, "mcpId": mcp }));
    for body in [remove("pmcp_nope"), remove(&docs_id), remove(&docs_id), command("project.mcp.remove", json!({ "projectId": p }))] {
        check.same("POST", "/api/commands", Some(body)).await;
    }
    check.observe("requests after a remove", None, (200, rows_json(db, ledger).await));
    check.observe("stored values after a remove", None, (200, rows_json(db, stored).await));
    check.same("GET", "/api/projects/proj_mcpc/mcps", None).await;

    // Each value write left one masked chat event in the PM conversation.
    let events = format!("select type, chat_surface, turn_id, actor_id, payload from events where chat_id = '{conversation}' and type = 'config.updated' order by seq");
    check.observe("config.updated events", None, (200, rows_json(db, &events).await));
    check.finish()
}
