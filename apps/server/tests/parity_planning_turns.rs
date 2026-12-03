//! A PM turn's life is the same whichever side runs it ("The chat engine" in
//! `docs/server.md`): one scripted worker on Claude Code takes a PM turn a
//! `chat.send` started, streams its session, progress and answer, and
//! completes it; a message sent meanwhile waits as pending and is delivered
//! as the next turn when the first completes, which the worker then fails.
//! The worker's frames and the rows left behind must match between the
//! TypeScript hub, the Rust hub with the TypeScript turn source, and the
//! Rust turn source and engine (`AUTOPILOT_WORKER_HUB=rust` with
//! `AUTOPILOT_PLUGIN_HOST=rust`).

mod support;

use std::sync::LazyLock;

use autopilot_contracts::runtime_identity::runtime_fingerprint;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, normalize, rows_json};
use support::worker::{admit, wait_for, Worker, KEY, RUNTIME};
use support::{start_with, Database, Side};

static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(pturn|please|pmsg|att|memsel|minj)_[0-9a-f]{10}\b").unwrap());
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})").unwrap());

/// Values that differ between two runs by design: generated ids, tokens,
/// clocks, and whatever names the server's port or data directory.
fn mask(value: &Value, base: &str, data_dir: &str) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let secret = key.to_ascii_lowercase().ends_with("token") && value.is_string();
                    (key.clone(), if secret { json!("<generated>") } else { mask(value, base, data_dir) })
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|item| mask(item, base, data_dir)).collect()),
        Value::String(text) => {
            let text = text.replace(base, "<server>").replace(data_dir, "<data>");
            let text = GENERATED.replace_all(&text, "$1_<generated>");
            json!(TIMESTAMP.replace_all(&text, "<time>"))
        }
        other => other.clone(),
    }
}

struct Transcript {
    base: String,
    data_dir: String,
    steps: Vec<Value>,
}

impl Transcript {
    fn step(&mut self, name: &str, worker: &mut Worker, answer: Value, rows: Value) {
        let received: Vec<Value> = worker.received.drain(..).map(|frame| normalize(&mask(&frame, &self.base, &self.data_dir), true)).collect();
        let answer = normalize(&mask(&answer, &self.base, &self.data_dir), true);
        let rows = normalize(&mask(&rows, &self.base, &self.data_dir), true);
        self.steps.push(json!({ "step": name, "answer": answer, "received": received, "rows": rows }));
    }
}

async fn rows(db: &PgPool) -> Value {
    json!({
        "turns": rows_json(db, "select surface, chat_id, request_key, status, adapter, model, profile_id, runtime_id, epoch, error, summary, waiting,
                                       data, token is null as tokenless, broker_token is null as brokerless
                                  from chat_turns order by created_at, id").await,
        "events": rows_json(db, "select chat_surface, chat_id, turn_id, type, payload, actor_id from events where chat_id = 'pconv_pm' order by seq").await,
        "pending": rows_json(db, "select surface, chat_id, request_key, position, text, mode, status, error, turn_id from chat_pending_messages order by position").await,
        "requests": rows_json(db, "select surface, chat_id, request_key, status, result from chat_requests order by request_key").await,
        "tools": rows_json(db, "select tool_key, version, scope_kind from tool_leases order by tool_key").await,
        "memory": rows_json(db, "select subject_kind, surface, query from memory_injections order by created_at").await,
    })
}

fn fence(lease: &Value) -> Value {
    json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": "planning" })
}

fn with(base: &Value, extra: Value) -> Value {
    let mut merged = base.clone();
    merged.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    merged
}

async fn seed(db: &PgPool) {
    for statement in [
        "insert into projects (id, name, slug, description) values ('proj_pm', 'Release', 'release', 'Ship the release')",
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_pm', 'proj_pm', 'Project manager', 'pm')",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values ('ptask_pm', 'proj_pm', 'Write the changelog', 'All of it', 'backlog', 0, 'feature')",
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name, created_at) values ('prof_claude', 'claude', 'Work', now() - interval '1 day')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install',
            '{\"v\": 1, \"alg\": \"xchacha20poly1305-ietf\", \"nonce\": \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn send(server: &support::Server, key: &str, text: &str) -> Value {
    let payload = json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "text": text, "requestKey": key });
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&command("chat.send", payload))).await;
    json!({ "status": status, "answer": answer })
}

/// One PM turn and the message queued behind it, against one control plane.
async fn transcript(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    seed(&db).await;
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };

    let capabilities = json!({
        "protocol": 2, "adapters": ["claude"], "maxConcurrent": 2, "workspaces": ["shared"],
        "harnesses": [{ "id": "claude", "adapter": "claude", "status": "ready" }],
    });
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities).await;
    admit(&server, &mut worker).await;
    let fingerprint = runtime_fingerprint(KEY).unwrap();
    sqlx::query("insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values ('vault_install', 'runtime', $1, $2, '{}'::jsonb)")
        .bind(RUNTIME)
        .bind(&fingerprint)
        .execute(&db)
        .await
        .unwrap();

    let answer = send(&server, "req-plan", "Plan the release").await;
    let lease = worker.until(Some("lease")).await;
    t.step("sent and leased", &mut worker, answer, rows(&db).await);

    let fenced = fence(&lease);
    let event = |kind: &str, payload: Value| with(&fenced, json!({ "type": "event", "event": { "type": kind, "payload": payload } }));
    for (kind, payload, row) in [
        ("session.started", json!({ "sessionId": "claude-session-1", "resumable": true, "resumed": false }), None),
        ("tool.call", json!({ "tool": "Bash", "args": { "command": "autopilot planning context" } }), Some("agent.progress")),
        ("agent.message", json!({ "text": "Here is the plan." }), Some("agent.message")),
    ] {
        worker.send(event(kind, payload)).await;
        match row {
            Some(row) => wait_for(&db, &format!("select exists (select 1 from events where chat_id = 'pconv_pm' and type = '{row}')")).await,
            None => wait_for(&db, "select exists (select 1 from chat_turns where data ? 'harnessSessionId')").await,
        }
    }
    worker.send(with(&fenced, json!({ "type": "heartbeat" }))).await;
    let answer = send(&server, "req-docs", "And the docs").await;
    worker.listen(support::worker::SETTLE).await;
    t.step("streamed, and a message queued behind the turn", &mut worker, answer, rows(&db).await);

    worker.send(with(&fenced, json!({ "type": "complete", "status": "completed", "summary": "Planned" }))).await;
    let next = worker.until(Some("lease")).await;
    t.step("completed, and the queued message leased", &mut worker, json!(null), rows(&db).await);

    worker.send(with(&fenced, json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "late" } } }))).await;
    worker.until(Some("error")).await;
    t.step("a stale lease is refused", &mut worker, json!(null), rows(&db).await);

    let (status, stopped) = server.call(Side::Rust, "POST", "/api/commands", Some(&command("chat.stop", json!({ "ref": { "surface": "planning", "id": "pconv_pm" } })))).await;
    worker.until(Some("cancel")).await;
    t.step("stopped", &mut worker, json!({ "status": status, "answer": stopped }), rows(&db).await);

    worker.send(with(&fence(&next), json!({ "type": "complete", "status": "cancelled" }))).await;
    worker.until(Some("error")).await;
    t.step("the stopped turn's completion is stale", &mut worker, json!(null), rows(&db).await);

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pm_turn_is_the_same_whichever_side_runs_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = transcript(&[("AUTOPILOT_WORKER_HUB", "typescript")]).await;
    let sides = [
        ("rust hub, TypeScript turns", transcript(&[("AUTOPILOT_WORKER_HUB", "rust")]).await),
        ("rust turns", transcript(&[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust")]).await),
    ];
    for (name, steps) in &sides {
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
