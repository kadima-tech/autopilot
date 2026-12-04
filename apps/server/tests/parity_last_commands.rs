//! The last commands the all-rust control plane (`AUTOPILOT_WORKER_HUB=rust`,
//! `AUTOPILOT_PLUGIN_HOST=rust`) forwarded to the TypeScript API, and the
//! worker requests behind them: the capture tray, importing a harness
//! profile, continuing a workstream from its transcript, and the requests
//! that wait on a worker (installs, model refreshes) with the reports a
//! worker sends on its own (credentials, allowances, `broker.token`) and the
//! plugins' worker halves. Each is held to what the TypeScript side did, as a
//! recorded group or as a scripted worker's transcript compared between the
//! TypeScript hub and this server's.

mod support;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, normalize, rows_json, Check};
use support::worker::{admit, mask, wait_for, Worker, SETTLE};
use support::{repo_root, start_with, Database, Server, Side};

const ALL_RUST: &[(&str, &str)] = &[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust"), ("CI_RESPONDER_POLL_MS", "0")];

static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(ncap|pnote|prof)_[0-9a-f]{10}\b").unwrap());
/// A new workstream's branch ends in the last five characters of its generated id.
static BRANCH_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(agent/[a-z0-9-]+)-[0-9a-f]{5}\b").unwrap());
static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b").unwrap());

/// Generated ids the shared masking does not know, and the paths of this run's temporary folders.
fn clean(value: &Value, paths: &[(&str, &str)]) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), clean(value, paths))).collect()),
        Value::Array(items) => Value::Array(items.iter().map(|item| clean(item, paths)).collect()),
        Value::String(text) => {
            let text = BRANCH_TAIL.replace_all(text, "${1}-<tail>");
            let mut text = UUID.replace_all(&GENERATED.replace_all(&text, "${1}_<generated>"), "<uuid>").into_owned();
            for (path, name) in paths {
                text = text.replace(path, name);
            }
            json!(text)
        }
        other => other.clone(),
    }
}

/// One request through the side under test, recorded or compared with the paths and ids cleaned.
async fn step(check: &mut Check<'_>, paths: &[(&str, &str)], name: &str, payload: Value) -> Value {
    let body = command(name, payload);
    let (status, answer) = check.server.call(check.side(), "POST", "/api/commands", Some(&body)).await;
    check.observe(&format!("POST /api/commands {name}"), Some(clean(&body, paths)), (status, clean(&answer, paths)));
    answer
}

async fn observe(check: &mut Check<'_>, db: &PgPool, paths: &[(&str, &str)], name: &str, sql: &str) {
    let rows = rows_json(db, sql).await;
    check.observe(name, None, (200, clean(&rows, paths)));
}

async fn seed(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

const CAPTURES: &str = "select title, body, status, project_id, route_basis, route_confidence::text as confidence, route_shorthand, reason, error, candidates,
       project_note_id is not null as noted, filed_at is not null as filed, created_by from note_captures order by created_at, id";
const NOTES: &str = "select n.project_id, n.title, n.body, n.status, n.captured_via, n.route_basis, n.route_confidence::text as confidence, n.route_shorthand, n.created_by,
       n.created_at = c.created_at as kept_time from project_notes n join note_captures c on c.id = n.capture_id order by n.created_at, n.id";

/// Wait for the background routing of a capture, then read it back.
async fn routed(check: &mut Check<'_>, db: &PgPool, answer: &Value) {
    let id = answer.pointer("/result/capture/id").and_then(Value::as_str).unwrap_or_else(|| panic!("no capture in {answer}"));
    wait_for(db, &format!("select status <> 'pending' from note_captures where id = '{id}'")).await;
    let (status, read) = check.server.call(Side::Rust, "GET", &format!("/api/note-captures/{id}"), None).await;
    check.observe("GET /api/note-captures/<capture> once routed", None, (status, clean(&read, &[])));
}

/// The capture tray: capturing, the background routing (a shorthand, content,
/// an unknown shorthand, an ambiguous note), resolving, retrying and the refusals.
#[tokio::test(flavor = "multi_thread")]
async fn the_capture_tray_answers_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, ALL_RUST).await;
    let db = database.pool().await;
    seed(&db, &[
        "insert into projects (id, name, slug, description, sort_order) values
           ('proj_web', 'Website', 'website', 'The marketing site', 0),
           ('proj_bill', 'Billing', 'billing', 'Invoices and payment reminders', 1)",
        "insert into repos (id, project_id, name, mirror_path, default_branch, sort_order) values ('repo_web', 'proj_web', 'web-app', '/mirrors/web.git', 'main', 0)",
    ])
    .await;
    let mut check = Check::new(&server, "last-commands-notes");
    let none: &[(&str, &str)] = &[];

    for payload in [
        json!({ "title": "", "body": "   " }),
        json!({ "title": "x".repeat(301), "body": "Too long a title" }),
        json!({ "body": "y".repeat(30_001) }),
    ] {
        step(&mut check, none, "note.capture", payload).await;
    }
    let shorthand = step(&mut check, none, "note.capture", json!({ "title": "  Header  ", "body": "Fix the header on #website" })).await;
    routed(&mut check, &db, &shorthand).await;
    let content = step(&mut check, none, "note.capture", json!({ "body": "The Billing invoices need payment reminders" })).await;
    routed(&mut check, &db, &content).await;
    let unknown = step(&mut check, none, "note.capture", json!({ "body": "Look into #nowhere soon" })).await;
    routed(&mut check, &db, &unknown).await;
    let vague = step(&mut check, none, "note.capture", json!({ "title": "Vague", "body": "Something to think about" })).await;
    routed(&mut check, &db, &vague).await;
    observe(&mut check, &db, none, "the captures after routing", CAPTURES).await;

    let id = |answer: &Value| answer.pointer("/result/capture/id").and_then(Value::as_str).unwrap().to_string();
    for (capture, project) in [(id(&vague), "proj_missing"), ("ncap_missing".to_string(), "proj_web"), (id(&vague), "proj_bill")] {
        step(&mut check, none, "note.capture.resolve", json!({ "captureId": capture, "projectId": project })).await;
    }
    step(&mut check, none, "note.capture.resolve", json!({ "captureId": id(&vague), "projectId": "proj_web" })).await;
    for capture in [id(&shorthand), "ncap_missing".to_string()] {
        step(&mut check, none, "note.capture.retry", json!({ "captureId": capture })).await;
    }
    let retried = step(&mut check, none, "note.capture.retry", json!({ "captureId": id(&unknown) })).await;
    routed(&mut check, &db, &retried).await;
    observe(&mut check, &db, none, "the captures at the end", CAPTURES).await;
    observe(&mut check, &db, none, "the notes they were filed as", NOTES).await;

    let failures = check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

/// `harness.profile.import`: a config folder (its allowlisted files and
/// folders, never a secret, a cache or an oversized file), importing the same
/// name again, one file, and every refusal.
#[tokio::test(flavor = "multi_thread")]
async fn importing_a_harness_profile_answers_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, ALL_RUST).await;
    let db = database.pool().await;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let config = root.join("claude-work");
    for (path, content) in [
        ("settings.json", "{\"model\": \"opus\"}".to_string()),
        ("CLAUDE.md", "# House rules\n".to_string()),
        ("notes.md", "not on the allowlist".to_string()),
        ("secret-token.json", "{}".to_string()),
        ("agents/reviewer.md", "Review carefully.".to_string()),
        ("agents/deep/deeper/deepest/far.md", "Too deep.".to_string()),
        ("agents/image.png", "binary".to_string()),
        ("agents/huge.md", "z".repeat(600 * 1024)),
        ("projects/session.json", "{}".to_string()),
        ("node_modules/pkg/index.js", "ignored".to_string()),
    ] {
        let file = config.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::write(root.join("CLAUDE.md"), "# One file\n").unwrap();
    std::fs::write(root.join("api-key.txt"), "sk").unwrap();
    std::fs::write(root.join(".credentials.json"), "{}").unwrap();
    std::fs::write(root.join("big.json"), "q".repeat(600 * 1024)).unwrap();
    let root_text = root.display().to_string();
    let paths: &[(&str, &str)] = &[(&root_text, "<scratch>")];
    let at = |name: &str| root.join(name).display().to_string();

    let mut check = Check::new(&server, "last-commands-profiles");
    for payload in [
        json!({ "harnessId": "nope", "path": at("claude-work") }),
        json!({ "harnessId": "claude", "path": at("missing") }),
        json!({ "harnessId": "claude", "path": at("empty") }),
        json!({ "harnessId": "claude", "path": at("api-key.txt") }),
        json!({ "harnessId": "claude", "path": at(".credentials.json") }),
        json!({ "harnessId": "claude", "path": at("big.json") }),
        json!({ "harnessId": "claude", "path": at("claude-work"), "settings": { "unknownSetting": true } }),
        json!({ "harnessId": "claude", "path": at("claude-work") }),
        json!({ "harnessId": "claude", "path": format!("{}/../claude-work/", at("empty")), "settings": { "permissionMode": "manual" } }),
        json!({ "harnessId": "claude", "path": at("CLAUDE.md"), "name": "  One file  " }),
    ] {
        step(&mut check, paths, "harness.profile.import", payload).await;
    }
    observe(
        &mut check,
        &db,
        paths,
        "the imported profiles",
        "select harness_id, name, source_path, config_dir_env, config, settings from harness_profiles order by created_at, id",
    )
    .await;

    let failures = check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

/// `workstream.forkTranscript`: a continuation on the source's branch with
/// its pull request, the source archived; one that keeps the source and
/// changes harness; one from an imported Conductor session; and the refusals.
#[tokio::test(flavor = "multi_thread")]
async fn continuing_a_workstream_answers_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, ALL_RUST).await;
    let db = database.pool().await;
    seed(&db, &[
        "insert into runtimes (id, name, host, machine_id, status, token, last_seen, capabilities) values
           ('rt_fork', 'Fork box', 'fork.local', 'mach_fork', 'online', 'x', now(),
            '{\"adapters\": [\"claude\", \"scripted\"],
              \"harnesses\": [{\"id\": \"claude\", \"adapter\": \"claude\", \"status\": \"ready\", \"models\": {\"status\": \"ok\", \"models\": [\"sonnet\", {\"id\": \"opus\", \"default\": true}]}}]}'::jsonb)",
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name) values ('prof_claude', 'claude', 'Work')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb)",
        "insert into projects (id, name, slug, configuration) values ('proj_fork', 'Fork', 'fork', '{}'::jsonb)",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_fork', 'proj_fork', 'web', '/mirrors/fork-web.git', 'https://github.com/acme/web.git', 'trunk', 0),
           ('repo_fork2', 'proj_fork', 'api', '/mirrors/fork-api.git', 'https://github.com/acme/api.git', 'main', 1)",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values ('ptask_fork', 'proj_fork', 'Login', 'Make login work', 'in_progress', 0, 'feature')",
        "insert into workstreams (id, project_id, project_task_id, repo_id, title, objective, branch, base_branch, pr_number, pr_url, pr_provider, status) values
           ('ws_src', 'proj_fork', 'ptask_fork', 'repo_fork2', 'Fix the login form so that it accepts every valid email address', 'Make login work', 'agent/login', 'main', 7, 'https://github.com/acme/api/pull/7', 'github', 'idle')",
        "insert into workstreams (id, project_id, repo_id, title, objective, branch, base_branch, imported_session) values
           ('ws_imp', 'proj_fork', 'repo_fork', 'Imported', '', 'conductor/imp', 'trunk', '{\"id\": \"sess_1\", \"harness\": \"claude\", \"adapter\": \"claude\", \"model\": \"opus\"}'::jsonb)",
        "insert into tasks (id, workstream_id, title, objective, risk) values ('task_src', 'ws_src', 'Login', 'Make login work', 'low')",
        "insert into runs (id, task_id, workstream_id, adapter, model, profile_id, status, created_at) values
           ('run_src', 'task_src', 'ws_src', 'claude', 'sonnet', 'prof_claude', 'completed', now() - interval '1 hour')",
        r#"insert into events (workstream_id, type, actor_id, payload) values
           ('ws_src', 'user.message', 'local-user', '{"text": "Also check the reset link"}'),
           ('ws_src', 'run.completed', 'worker', '{"runId": "run_src", "summary": "Validated emails with the RFC grammar"}'),
           ('ws_src', 'git.commit', 'worker', '{"sha": "0123456789abcdef", "subject": "Accept plus addresses"}'),
           ('ws_src', 'git.commit', 'worker', '{"sha": "fedcba9876543210"}'),
           ('ws_src', 'user.message', 'local-user', '{"text": ""}')"#,
    ])
    .await;
    let none: &[(&str, &str)] = &[];
    let mut check = Check::new(&server, "last-commands-fork");
    step(&mut check, none, "workstream.forkTranscript", json!({ "workstreamId": "ws_missing" })).await;
    step(&mut check, none, "workstream.forkTranscript", json!({ "workstreamId": "ws_src", "adapter": "scripted", "archiveSource": false })).await;
    step(&mut check, none, "workstream.forkTranscript", json!({ "workstreamId": "ws_imp" })).await;
    step(&mut check, none, "workstream.forkTranscript", json!({ "workstreamId": "ws_src" })).await;
    observe(
        &mut check,
        &db,
        none,
        "the workstreams",
        "select project_id, project_task_id, repo_id, title, objective, branch, base_branch, archived, pr_number, pr_url from workstreams order by created_at, id",
    )
    .await;
    observe(&mut check, &db, none, "their runs", "select workstream_id like 'ws_src' as source, adapter, model, profile_id, status from runs order by created_at, id").await;
    observe(&mut check, &db, none, "their events", "select type, actor_id, payload from events order by seq").await;

    let failures = check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

struct Transcript {
    base: String,
    data_dir: String,
    steps: Vec<Value>,
}

impl Transcript {
    fn step(&mut self, name: &str, worker: &mut Worker, answer: Value, rows: Value) {
        let clean = |value: &Value| normalize(&clean(&mask(value, &self.base, &self.data_dir), &[]), true);
        let received: Vec<Value> = worker.received.drain(..).map(|frame| clean(&frame)).collect();
        self.steps.push(json!({ "step": name, "answer": clean(&answer), "received": received, "rows": clean(&rows) }));
    }
}

async fn post(server: &Server, kind: &str, payload: Value) -> Value {
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&command(kind, payload))).await;
    json!({ "status": status, "answer": answer })
}

/// A command that waits for the worker: sent in the background while the worker answers.
fn pending(server: &Server, kind: &'static str, payload: Value) -> tokio::task::JoinHandle<Value> {
    let (base, http) = (server.base.clone(), server.http.clone());
    tokio::spawn(async move {
        let response = http.post(format!("{base}/api/commands")).bearer_auth(support::TOKEN).json(&command(kind, payload)).send().await.unwrap();
        let status = response.status().as_u16();
        json!({ "status": status, "answer": response.json::<Value>().await.unwrap() })
    })
}

async fn capabilities(db: &PgPool) -> Value {
    rows_json(db, "select id, capabilities from runtimes order by id").await
}

/// Answer the request a worker received with `reply`, the request's id added.
async fn answer(worker: &mut Worker, kind: &str, reply: Value) {
    let request = worker.until(Some(kind)).await;
    let mut reply = reply;
    reply["requestId"] = request["requestId"].clone();
    worker.send(reply).await;
}

/// The requests that wait on a worker, and what a worker reports by itself,
/// against one control plane.
async fn machine_requests(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect_as(
        &server,
        support::worker::RUNTIME,
        support::worker::KEY,
        json!({
            "protocol": 2, "adapters": ["scripted", "claude"], "maxConcurrent": 1, "workspaces": ["shared"],
            "harnesses": [{ "id": "claude", "adapter": "claude", "status": "ready", "models": { "status": "ok", "models": ["sonnet", "opus"] } }],
        }),
    )
    .await;
    admit(&server, &mut worker).await;

    let refresh = pending(&server, "harness.models.refresh", json!({ "harnessId": "claude" }));
    answer(&mut worker, "models.refresh", json!({ "type": "models.refresh.result", "ok": false, "detail": "", "catalogs": { "claude": { "status": "error", "models": [], "detail": "The CLI is signed out." } } })).await;
    let answered = refresh.await.unwrap();
    t.step("a failed model refresh keeps the last list", &mut worker, answered, capabilities(&db).await);

    let refresh = pending(&server, "harness.models.refresh", json!({ "runtimeId": support::worker::RUNTIME }));
    answer(&mut worker, "models.refresh", json!({ "type": "models.refresh.result", "ok": true, "detail": "", "catalogs": {} })).await;
    let answered = refresh.await.unwrap();
    t.step("a refresh that reports nothing new", &mut worker, answered, capabilities(&db).await);

    let answered = post(&server, "harness.models.refresh", json!({ "runtimeId": "rt_away" })).await;
    t.step("a runtime that is not online", &mut worker, answered, capabilities(&db).await);

    let install = pending(&server, "harness.install", json!({ "runtimeId": support::worker::RUNTIME, "harnessId": "codex" }));
    answer(&mut worker, "harness.install", json!({ "type": "harness.install.result", "ok": false, "detail": "npm is not installed." })).await;
    let answered = install.await.unwrap();
    t.step("a harness install that fails", &mut worker, answered, capabilities(&db).await);

    let install = pending(&server, "harness.install", json!({ "runtimeId": support::worker::RUNTIME, "harnessId": "codex" }));
    answer(&mut worker, "harness.install", json!({ "type": "harness.install.result", "ok": true, "detail": "Installed Codex 1.2." })).await;
    let answered = install.await.unwrap();
    t.step("a harness install", &mut worker, answered, capabilities(&db).await);

    let install = pending(&server, "sandbox.install", json!({}));
    answer(&mut worker, "sandbox.install", json!({ "type": "sandbox.install.result", "ok": true, "detail": "OpenShell 0.4 installed.", "sandbox": { "id": "openshell", "available": true, "version": "0.4" } })).await;
    let answered = install.await.unwrap();
    t.step("OpenShell installed", &mut worker, answered, capabilities(&db).await);

    worker.send(json!({ "type": "credentials.report", "profiles": [{ "profileId": "prof_a", "ready": true }, { "profileId": "prof_b", "ready": false, "detail": "x".repeat(600) }, { "ready": true }] })).await;
    // The TypeScript hub handles a socket's messages concurrently, so a usage
    // report sent at once could overwrite the readiness it has not stored yet.
    wait_for(&db, "select capabilities ? 'credentialProfiles' from runtimes where id = 'rt_parity'").await;
    worker.send(json!({ "type": "credentials.usage", "profiles": [{ "profileId": "prof_a", "usage": { "status": "ok", "allowance": "subscription", "windows": [{ "label": "5h", "usedPercent": 40 }] } }, { "profileId": "prof_c", "usage": "nonsense" }] })).await;
    worker.send(json!({ "type": "credentials.report", "profiles": [] })).await;
    worker.send(json!({ "type": "broker.token", "requestId": "req_token", "profileId": "prof_none" })).await;
    worker.send(json!({ "type": "broker.token", "profileId": "prof_none" })).await;
    worker.until(Some("broker.token.result")).await;
    wait_for(&db, "select capabilities ? 'profileUsage' from runtimes where id = 'rt_parity'").await;
    t.step("reports and an allowance token", &mut worker, json!(null), capabilities(&db).await);

    let refresh = pending(&server, "harness.models.refresh", json!({}));
    worker.until(Some("models.refresh")).await;
    worker.received.clear();
    drop(worker.socket.take());
    let answered = refresh.await.unwrap();
    t.step("the worker leaves while refreshing", &mut worker, answered, json!(null));

    wait_for(&db, "select status = 'offline' from runtimes where id = 'rt_parity'").await;
    let answered = post(&server, "sandbox.install", json!({})).await;
    t.step("no runtime online", &mut worker, answered, json!(null));

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

fn compare(typescript: &[Value], sides: &[(&str, Vec<Value>)]) {
    for (name, steps) in sides {
        for (expected, actual) in typescript.iter().zip(steps) {
            assert_eq!(
                expected,
                actual,
                "{name}: step {} differs\n typescript: {}\n {name}: {}",
                expected["step"],
                serde_json::to_string_pretty(expected).unwrap(),
                serde_json::to_string_pretty(actual).unwrap()
            );
        }
        assert_eq!(typescript.len(), steps.len(), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_that_wait_on_a_worker_are_the_same_whichever_side_holds_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = machine_requests(&[("AUTOPILOT_WORKER_HUB", "typescript")]).await;
    let rust_hub = machine_requests(&[("AUTOPILOT_WORKER_HUB", "rust")]).await;
    let all_rust = machine_requests(ALL_RUST).await;
    compare(&typescript, &[("rust hub", rust_hub), ("all rust", all_rust)]);
}

/// An installed harness plugin's worker half reaching an approved worker, and leaving it when the plugin is turned off.
async fn worker_halves(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    let echo = repo_root().join("examples/plugins/echo-harness").display().to_string();
    let rows = || async { rows_json(&db, "select id, enabled from plugins order by id").await };

    let answered = post(&server, "plugin.install", json!({ "source": { "kind": "path", "path": echo }, "approve": ["worker:execute"] })).await;
    worker.until(Some("plugins.update")).await;
    worker.listen(SETTLE * 3).await;
    t.step("installing a harness plugin sends its worker half", &mut worker, answered, rows().await);

    let answered = post(&server, "plugin.disable", json!({ "pluginId": "example.echo-harness" })).await;
    worker.until(Some("plugins.update")).await;
    worker.listen(SETTLE * 3).await;
    t.step("turning it off takes it back", &mut worker, answered, rows().await);

    let answered = post(&server, "plugin.enable", json!({ "pluginId": "example.echo-harness" })).await;
    worker.until(Some("plugins.update")).await;
    worker.listen(SETTLE * 3).await;
    t.step("turning it on again", &mut worker, answered, rows().await);

    drop(worker.socket.take());
    let mut again = Worker::connect(&server).await;
    again.hello("inc_again").await;
    again.until(Some("plugins.update")).await;
    again.listen(SETTLE).await;
    again.received.retain(|frame| frame["type"] == "plugins.update");
    t.step("a reconnecting worker gets it with its hello", &mut again, json!(null), json!(null));

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugins_worker_half_is_the_same_whichever_side_packages_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = worker_halves(&[("AUTOPILOT_WORKER_HUB", "typescript")]).await;
    let all_rust = worker_halves(ALL_RUST).await;
    compare(&typescript, &[("all rust", all_rust)]);
}
