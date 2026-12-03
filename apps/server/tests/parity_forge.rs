//! The routes that call the forge and tool plugins answer the same under both
//! values of `AUTOPILOT_PLUGIN_HOST`, held to the answers the TypeScript
//! handlers gave (see `docs/server.md`, "The plugin host"):
//!
//! - `plugin-tools`: the plugin tool route (`POST /api/agent/tools/call/:key`) for
//!   an installed plugin's tool, with every refusal, the storage it leaves,
//!   and the plugin running in exactly one process.
//! - `forge`: a change request read (`GET /api/workstreams/:id/change`, with
//!   the `change.observed` it appends and the reading it records), a
//!   workstream's and a project's CI, one run, and assigning a CI source.
//!
//! The built-in plugins run for real with their network stubbed: GitLab is
//! pointed at a local server that answers like GitLab's API
//! (`GITLAB_HOST`), GitHub has no credential, and `gh` and `glab` on the
//! `PATH` are scripts that fail, so nothing reaches a real forge.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use support::parity::{command, mode, rows_json, Check, Mode};
use support::{start_with, Database, Server, Side};

const TOOLS: &str = "plugin-tools";
const FORGE: &str = "forge";

/// A finished pipeline of `acme/app`, as GitLab's API returns one.
fn pipeline(id: u64, sha: &str, status: &str, source: &str, started: &str) -> Value {
    json!({
        "id": id, "iid": id % 100, "name": null, "sha": sha, "status": status, "source": source,
        "created_at": started, "started_at": started, "finished_at": null, "duration": 61.4,
        "web_url": format!("https://gitlab.example.test/acme/app/-/pipelines/{id}"),
    })
}

fn job(id: u64, name: &str, status: &str, erased: bool) -> Value {
    json!({
        "id": id, "name": name, "stage": "test", "status": status, "started_at": "2026-01-01T10:00:00.000Z",
        "finished_at": "2026-01-01T10:01:00.000Z", "duration": 60.2, "erased_at": if erased { json!("2026-01-02T00:00:00.000Z") } else { Value::Null },
        "web_url": format!("https://gitlab.example.test/acme/app/-/jobs/{id}"),
    })
}

/// What the stub answers for one request: a status and a body (JSON, or text for a trace).
fn gitlab_answer(target: &str) -> (u16, String) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let has = |part: &str| query.split('&').any(|pair| pair == part);
    let json = |value: Value| (200, value.to_string());
    let missing = (404, json!({ "message": "404 Not found" }).to_string());
    let Some(rest) = path.strip_prefix("/api/v4") else { return missing };
    if rest == "/user" {
        return json(json!({ "id": 7, "username": "stub-user" }));
    }
    if rest.starts_with("/projects/acme%2Fdenied/") {
        return (403, json!({ "message": "403 Forbidden" }).to_string());
    }
    let Some(rest) = rest.strip_prefix("/projects/acme%2Fapp") else { return missing };
    match rest {
        "/merge_requests/7" => json(json!({
            "iid": 7, "web_url": "https://gitlab.example.test/acme/app/-/merge_requests/7", "state": "opened",
            "merge_status": "can_be_merged", "detailed_merge_status": "mergeable", "draft": false, "title": "Add the thing",
            "source_branch": "feature", "sha": "abc123", "diff_refs": { "base_sha": "base000" }, "merge_commit_sha": null,
        })),
        "/merge_requests/7/pipelines" => json(json!([pipeline(102, "abc123", "failed", "merge_request_event", "2026-01-01T10:05:00.000Z")])),
        "/pipelines" if has("ref=feature") => json(json!([pipeline(101, "abc123", "success", "push", "2026-01-01T10:00:00.000Z")])),
        "/pipelines" if has("ref=main") => json(json!([pipeline(90, "main000", "success", "push", "2025-12-31T09:00:00.000Z")])),
        "/pipelines" if has("sha=abc123") => json(json!([
            pipeline(101, "abc123", "success", "push", "2026-01-01T10:00:00.000Z"),
            pipeline(103, "abc123", "canceled", "web", "2026-01-01T09:00:00.000Z"),
        ])),
        "/pipelines" if has("sha=old999") => json(json!([pipeline(80, "old999", "skipped", "push", "2025-12-01T09:00:00.000Z")])),
        "/pipelines" => json(json!([])),
        "/pipelines/101" => json(pipeline(101, "abc123", "success", "push", "2026-01-01T10:00:00.000Z")),
        "/pipelines/101/jobs" | "/pipelines/90/jobs" => json(json!([job(5, "unit", "success", false), job(6, "lint", "failed", true)])),
        "/jobs/5/trace" => (200, "ok 1 - it works\n".to_string()),
        _ => missing,
    }
}

async fn gitlab_stub() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                    }
                }
                let request = String::from_utf8_lossy(&buffer);
                let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (status, body) = gitlab_answer(&target);
                let kind = if body.starts_with('{') || body.starts_with('[') { "application/json" } else { "text/plain" };
                let reply = format!(
                    "HTTP/1.1 {status} Stub\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    port
}

/// `gh` and `glab` that know no account, first on the `PATH`.
fn failing_clis(dir: &Path) -> String {
    for name in ["gh", "glab"] {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
    }
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default())
}

/// The example Hello plugin, copied where only this run installs it from, so its processes can be counted.
fn hello_copy(dir: &Path) -> PathBuf {
    let from = support::repo_root().join("examples/plugins/hello");
    let to = dir.join("hello");
    std::fs::create_dir_all(&to).unwrap();
    for file in ["autopilot-plugin.json", "server.mjs"] {
        std::fs::copy(from.join(file), to.join(file)).unwrap();
    }
    to.canonicalize().unwrap()
}

/// The processes running an installed plugin from `dir`.
fn plugin_processes(dir: &Path) -> usize {
    let output = std::process::Command::new("ps").args(["-axww", "-o", "command="]).output().unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("plugin-process.mjs") && line.contains(&dir.display().to_string()))
        .count()
}

/// Whether this host value's run writes the recording of `group`.
fn records_here(group: &str, host: &str) -> bool {
    match mode(group) {
        Mode::Verify => true,
        Mode::Record(Side::TypeScript) => host == "typescript",
        Mode::Record(Side::Rust) => host == "rust",
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_typescript_plugin_runtime_answers_as_recorded() {
    forge_answers_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rust_plugin_host_answers_as_recorded() {
    forge_answers_as_recorded("rust").await;
}

async fn forge_answers_as_recorded(host: &str) {
    let (tools_here, forge_here) = (records_here(TOOLS, host), records_here(FORGE, host));
    if !tools_here && !forge_here {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let port = gitlab_stub().await;
    let scratch = tempfile::tempdir().unwrap();
    let path = failing_clis(scratch.path());
    let hello = hello_copy(scratch.path());
    let gitlab = format!("http://127.0.0.1:{port}");
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[
            ("AUTOPILOT_PLUGIN_HOST", host),
            ("PATH", &path),
            ("GITLAB_HOST", &gitlab),
            ("GITLAB_TOKEN", "stub-token"),
            ("GL_TOKEN", ""),
            ("GITHUB_TOKEN", ""),
            ("GH_TOKEN", ""),
            ("GITHUB_OAUTH_CLIENT_ID", ""),
            ("GITHUB_CLIENT_ID", ""),
            // No poller may read a forge between the steps.
            ("AUTOPILOT_CHANGE_SYNC_MS", "0"),
            ("CI_RESPONDER_POLL_MS", "0"),
        ],
    )
    .await;
    let db = database.pool().await;
    seed(&db).await;
    let masks = Masks { port };

    let mut failures = Vec::new();
    if tools_here {
        failures.extend(tools(&server, &db, &hello).await);
    }
    if forge_here {
        failures.extend(forge(&server, &db, &masks).await);
    }

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({host}):\n{}", failures.len(), failures.join("\n"));
}

/// What differs between runs but is not under test: the stub's port.
struct Masks {
    port: u16,
}

impl Masks {
    fn apply(&self, value: &Value) -> Value {
        let text = value
            .to_string()
            .replace(&format!("127.0.0.1:{}", self.port), "<gitlab stub>");
        serde_json::from_str(&text).unwrap()
    }
}

async fn step(check: &mut Check<'_>, masks: &Masks, method: &str, path: &str, body: Option<Value>) -> Value {
    let side = check.side();
    let (status, answer) = check.server.call(side, method, path, body.as_ref()).await;
    check.observe(&format!("{method} {path}"), body.map(|body| masks.apply(&body)), (status, masks.apply(&answer)));
    answer
}

/// A plugin tool call as a run makes it: its own token as the bearer (or none), never the operator's.
async fn tool(check: &mut Check<'_>, key: &str, token: Option<&str>, body: Option<Value>) {
    let path = format!("/api/agent/tools/call/{key}");
    let mut request = check.server.http.post(format!("{}{path}", check.server.base));
    if let Some(body) = &body {
        request = request.json(body);
    }
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if check.side() == Side::TypeScript {
        request = request.header("x-autopilot-legacy", "1");
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    let answer = serde_json::from_str(&text).unwrap_or(Value::String(text));
    check.observe(&format!("POST {path} as {}", token.unwrap_or("nobody")), body, (status, answer));
}

/// The TypeScript handler records a CI reading after it answered; the next step must not race it.
async fn recorded() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

async fn rows(check: &mut Check<'_>, db: &sqlx::PgPool, label: &str, sql: &str) {
    let rows = rows_json(db, sql).await;
    check.observe(label, None, (200, rows));
}

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values ('proj_forge', 'Forge', 'forge')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order, created_at) values
           ('repo_lab', 'proj_forge', 'app', '/tmp/app', 'https://gitlab.example.test/acme/app.git', 'main', 0, now() - interval '4 minutes'),
           ('repo_hub', 'proj_forge', 'hub', '/tmp/hub', 'https://github.com/acme/hub.git', 'main', 1, now() - interval '3 minutes'),
           ('repo_local', 'proj_forge', 'local', '/tmp/local', null, 'trunk', 2, now() - interval '2 minutes'),
           ('repo_denied', 'proj_forge', 'denied', '/tmp/denied', 'git@gitlab.example.test:acme/denied.git', 'main', 3, now() - interval '1 minute')",
        // `backlog`: the CI watch reads no workstream between the steps.
        "insert into workstreams (id, project_id, title, branch, repo_id, status, pr_number, pr_url, head_sha) values
           ('ws_lab', 'proj_forge', 'Lab', 'feature', 'repo_lab', 'backlog', 7, null, 'old999'),
           ('ws_gone', 'proj_forge', 'Gone', 'gone', 'repo_lab', 'backlog', 8, null, null),
           ('ws_nolink', 'proj_forge', 'No link', 'nolink', 'repo_lab', 'backlog', null, null, null),
           ('ws_badnum', 'proj_forge', 'Bad number', 'bad', 'repo_lab', 'backlog', null, 'https://gitlab.example.test/acme/app/-/issues/2', null),
           ('ws_hub', 'proj_forge', 'Hub', 'hub', 'repo_hub', 'backlog', 3, null, null),
           ('ws_local', 'proj_forge', 'Local', 'local', 'repo_local', 'backlog', 4, null, null),
           ('ws_denied', 'proj_forge', 'Denied', 'denied', 'repo_denied', 'backlog', null, null, null),
           ('ws_fresh', 'proj_forge', 'Fresh', '', 'repo_lab', 'backlog', null, null, null),
           ('ws_norepo', 'proj_forge', 'No repo', 'none', null, 'backlog', null, 'https://gitlab.example.test/acme/app/-/merge_requests/9', null)",
        "insert into tasks (id, workstream_id, title) values ('task_lab', 'ws_lab', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_live', 'task_lab', 'ws_lab', 'scripted', 'running'),
           ('run_pinned', 'task_lab', 'ws_lab', 'scripted', 'running')",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_forge', 'Builder', 'tok', 'online', 'rtfp-forge', 'approved', '{}'::jsonb)",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_live', 'run_live', 'rt_forge', 1, now() + interval '1 hour', 'active', 'tok-live'),
           ('lease_pinned', 'run_pinned', 'rt_forge', 1, now() + interval '1 hour', 'active', 'tok-pinned')",
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_forge', 'proj_forge', 'PM', 'pm')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, status, adapter, token, expires_at) values
           ('turn_pm', 'planning', 'pconv_forge', 'pconv_forge', 'running', 'scripted', 'tok-pm', now() + interval '1 hour')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}


async fn tools(server: &Server, db: &sqlx::PgPool, hello: &Path) -> Vec<String> {
    let mut check = Check::new(server, TOOLS);
    let install = command("plugin.install", json!({ "source": { "kind": "path", "path": hello.display().to_string() } }));
    // Installed through the side under test, so that side's runtime starts it. Only the outcome is
    // held: the workspace it answers with is `parity_plugins.rs`'s to check.
    let side = check.side();
    let (status, answer) = check.server.call(side, "POST", "/api/commands", Some(&install)).await;
    check.observe("installing Hello", None, (status, json!({ "ok": answer["ok"] })));
    for (lease, role) in [("lease_pinned", "engineering"), ("turn_pm", "pm")] {
        for key in ["example.hello.remember", "example.hello.recall"] {
            sqlx::query(
                "insert into tool_leases (lease_id, tool_key, tool_id, version, scope_kind, scope_id)
                 select $1, d.key, d.id, 1, 'role', $3 from tool_definitions d where d.key = $2",
            )
            .bind(lease)
            .bind(key)
            .bind(role)
            .execute(db)
            .await
            .unwrap();
        }
    }
    let (remember, recall) = ("example.hello.remember", "example.hello.recall");
    tool(&mut check, remember, None, Some(json!({ "input": { "text": "no token" } }))).await;
    tool(&mut check, "example.hello.nothing", Some("tok-pinned"), Some(json!({}))).await;
    tool(&mut check, remember, Some("tok-unknown"), Some(json!({ "input": { "text": "x" } }))).await;
    tool(&mut check, remember, Some("tok-live"), Some(json!({ "input": { "text": "x" } }))).await;
    tool(&mut check, remember, Some("tok-pinned"), Some(json!({ "input": { "text": "keep the cache warm" } }))).await;
    tool(&mut check, remember, Some("tok-pinned"), Some(json!({ "input": { "text": "  " } }))).await;
    tool(&mut check, remember, None, Some(json!({ "token": " tok-pm ", "input": { "text": "from the PM" } }))).await;
    tool(&mut check, recall, Some("tok-pm"), Some(json!({}))).await;
    tool(&mut check, recall, Some("tok-pinned"), None).await;
    sqlx::query(
        "update tool_grants set revoked_at = now()
          where scope_kind = 'role' and scope_id = 'engineering' and tool_id = (select id from tool_definitions where key = 'example.hello.recall')",
    )
    .execute(db)
    .await
    .unwrap();
    tool(&mut check, recall, Some("tok-pinned"), Some(json!({}))).await;
    rows(&mut check, db, "plugin storage", "select plugin_id, collection, key, value from plugin_storage order by plugin_id, collection, key").await;
    check.observe("processes running Hello", None, (200, json!(plugin_processes(hello))));
    check.finish()
}

async fn forge(server: &Server, db: &sqlx::PgPool, masks: &Masks) -> Vec<String> {
    let mut check = Check::new(server, FORGE);
    const EVENTS: &str = "select workstream_id, type, actor_id, payload from events where type in ('change.observed', 'ci.observed') order by seq";
    const READINGS: &str = "select workstream_id, kind, checked_at is not null as checked, error from repository_readings order by workstream_id, kind";

    for id in ["ws_lab", "ws_gone", "ws_nolink", "ws_badnum", "ws_hub", "ws_local", "ws_norepo", "ws_unknown"] {
        step(&mut check, masks, "GET", &format!("/api/workstreams/{id}/change"), None).await;
    }
    rows(&mut check, db, "change events", EVENTS).await;
    rows(&mut check, db, "projected change", "select pr_status, pr_url from workstreams where id = 'ws_lab'").await;
    // The same reading again appends nothing; a stored reading that differs is replaced.
    step(&mut check, masks, "GET", "/api/workstreams/ws_lab/change", None).await;
    sqlx::query("update workstreams set pr_status = jsonb_set(pr_status, '{headSha}', '\"older\"') where id = 'ws_lab'").execute(db).await.unwrap();
    step(&mut check, masks, "GET", "/api/workstreams/ws_lab/change", None).await;
    rows(&mut check, db, "change events after rereading", EVENTS).await;
    rows(&mut check, db, "change readings", READINGS).await;

    for id in ["ws_lab", "ws_hub", "ws_local", "ws_denied", "ws_fresh", "ws_norepo", "ws_unknown"] {
        step(&mut check, masks, "GET", &format!("/api/workstreams/{id}/ci"), None).await;
        recorded().await;
    }
    for (id, run) in [("ws_lab", "101"), ("ws_lab", "101"), ("ws_lab", "999"), ("ws_hub", "1"), ("ws_local", "1"), ("ws_unknown", "1")] {
        step(&mut check, masks, "GET", &format!("/api/workstreams/{id}/ci/runs/{run}"), None).await;
    }
    step(&mut check, masks, "GET", "/api/projects/proj_forge/ci", None).await;
    step(&mut check, masks, "GET", "/api/projects/proj_none/ci", None).await;
    for body in [
        json!({ "provider": "nope", "target": "x" }),
        json!({ "provider": "gitlab", "target": "  " }),
        json!({ "provider": "gitlab", "target": " acme/app " }),
        json!({ "provider": null }),
    ] {
        step(&mut check, masks, "PUT", "/api/workstreams/ws_local/ci-source", Some(body)).await;
        recorded().await;
        rows(&mut check, db, "CI source", "select ci_provider, ci_target from repos where id = 'repo_local'").await;
    }
    step(&mut check, masks, "PUT", "/api/workstreams/ws_unknown/ci-source", Some(json!({ "provider": null }))).await;
    rows(&mut check, db, "CI events", EVENTS).await;
    rows(&mut check, db, "CI readings", READINGS).await;
    rows(&mut check, db, "projected CI", "select id, ci_status from workstreams where ci_status is not null order by id").await;
    check.finish()
}
