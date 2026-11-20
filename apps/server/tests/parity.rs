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
    let id = ["rpol_", "rnode_", "redge_"].iter().any(|prefix| {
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
async fn routing_routes_answer_as_the_typescript_api_does() {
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
