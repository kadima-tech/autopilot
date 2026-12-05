//! The Head of Product's and the voice agent's turns are the same whichever
//! side runs them ("Supervisor and voice turns in Rust" in `docs/server.md`).
//!
//! One scripted worker on Claude Code, which offers the supervisor and voice
//! roles, takes a Head of Product turn a `POST /api/supervisor/messages`
//! started; the turn asks the PM a question through its voice tool, the
//! PM's thread turn answers, and the reply starts the Head of Product's next
//! turn by itself. A voice message reaches the agent (no Jev key) and is
//! stopped, and an instruction routed to the PM queues its turn. The frames
//! and rows must match between the TypeScript hub, the Rust hub with the
//! TypeScript turn source, and the Rust turn source
//! (`AUTOPILOT_WORKER_HUB=rust` with `AUTOPILOT_PLUGIN_HOST=rust`).
//!
//! The `supervisor-routes` group holds the two chats' routes, with no
//! worker online, to the TypeScript handlers' recorded answers.

mod support;

use std::sync::LazyLock;

use autopilot_contracts::runtime_identity::runtime_fingerprint;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{normalize, rows_json, Check};
use support::worker::{admit, wait_for, Worker, KEY, RUNTIME};
use support::{start_with, Database, Side};

static GENERATED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(sturn|slease|pturn|please|pmsg|pconv|athread|aex|att|memsel|minj)_[0-9a-f]{10}\b").unwrap());
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})").unwrap());
/// How long a voice turn took, which no two runs share.
const CLOCKS: &[&str] = &["ms", "agent", "total", "fast"];

const ALL_RUST: &[(&str, &str)] = &[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust")];

fn mask(value: &Value, base: &str, data_dir: &str) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let secret = key.to_ascii_lowercase().ends_with("token") && value.is_string();
                    let clock = CLOCKS.contains(&key.as_str()) && value.is_number();
                    (key.clone(), if secret || clock { json!("<generated>") } else { mask(value, base, data_dir) })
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
        let masked = |value: &Value| normalize(&mask(value, &self.base, &self.data_dir), true);
        let received: Vec<Value> = worker.received.drain(..).map(|frame| masked(&frame)).collect();
        self.steps.push(json!({ "step": name, "answer": masked(&answer), "received": received, "rows": masked(&rows) }));
    }
}

async fn rows(db: &PgPool) -> Value {
    json!({
        "turns": rows_json(db, "select surface, chat_id, request_key, status, adapter, model, profile_id, runtime_id, epoch, error, summary, waiting,
                                       data, token is null as tokenless
                                  from chat_turns order by created_at, id").await,
        "events": rows_json(db, "select chat_surface, chat_id, turn_id, type, payload, actor_id from events where chat_surface is not null order by seq").await,
        "threads": rows_json(db, "select t.asker_kind, t.asker_surface, t.asker_chat_id, t.answerer_kind, e.question, e.status, e.answer, e.delivered_at is null as unread
                                    from agent_threads t join agent_exchanges e on e.thread_id = t.id order by e.created_at").await,
        "requests": rows_json(db, "select surface, chat_id, request_key, status, result from chat_requests order by surface, request_key").await,
    })
}

fn fence(lease: &Value) -> Value {
    json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": lease["chat"]["surface"] })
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
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name, created_at) values ('prof_claude', 'claude', 'Work', now() - interval '1 day')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install',
            '{\"v\": 1, \"alg\": \"xchacha20poly1305-ietf\", \"nonce\": \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn post(server: &support::Server, path: &str, body: Value) -> Value {
    let (status, answer) = server.call(Side::Rust, "POST", path, Some(&body)).await;
    json!({ "status": status, "answer": answer })
}

/// The supervisor surface's turns against one control plane.
async fn transcript(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    seed(&db).await;
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };

    let capabilities = json!({
        "protocol": 2, "adapters": ["claude"], "maxConcurrent": 3, "workspaces": ["shared"], "supervisorChat": true, "voiceChat": true,
        "harnesses": [{ "id": "claude", "adapter": "claude", "status": "ready" }],
    });
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities).await;
    admit(&server, &mut worker).await;
    sqlx::query("insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values ('vault_install', 'runtime', $1, $2, '{}'::jsonb)")
        .bind(RUNTIME)
        .bind(runtime_fingerprint(KEY).unwrap())
        .execute(&db)
        .await
        .unwrap();

    let answer = post(&server, "/api/supervisor/messages", json!({ "text": "How is the release going?", "requestKey": "hop-1" })).await;
    let head = worker.until(Some("lease")).await;
    t.step("a message to the Head of Product is leased", &mut worker, answer, rows(&db).await);

    let fenced = fence(&head);
    worker.send(with(&fenced, json!({ "type": "event", "event": { "type": "tool.call", "payload": { "tool": "Bash", "args": { "command": "autopilot planning context" } } } }))).await;
    wait_for(&db, "select exists (select 1 from events where chat_surface = 'supervisor' and type = 'tool.call')").await;
    worker.send(with(&fenced, json!({ "type": "heartbeat" }))).await;
    let busy = post(&server, "/api/supervisor/messages", json!({ "text": "And the docs?", "requestKey": "hop-2" })).await;
    let again = post(&server, "/api/supervisor/messages", json!({ "text": "How is the release going?", "requestKey": "hop-1" })).await;
    worker.listen(support::worker::SETTLE).await;
    t.step("streamed; a second message is refused and a retry is the same turn", &mut worker, json!([busy, again]), rows(&db).await);

    let token = head["tools"]["token"].as_str().expect("a Head of Product turn holds its tools' token").to_string();
    let (status, asked) = server
        .http
        .post(format!("{}/api/voice/tools/ask_pm", server.base))
        .bearer_auth(&token)
        .json(&json!({ "input": { "projectId": "proj_pm", "question": "What is left before the release?" } }))
        .send()
        .await
        .map(|response| (response.status().as_u16(), response))
        .unwrap();
    let asked: Value = asked.json().await.unwrap();
    let thread = worker.until(Some("lease")).await;
    t.step("it asks the PM, whose thread turn is leased", &mut worker, json!({ "status": status, "answer": asked }), rows(&db).await);

    worker.send(with(&fenced, json!({ "type": "complete", "status": "completed", "summary": "I asked the PM." }))).await;
    wait_for(&db, "select exists (select 1 from chat_turns where surface = 'supervisor' and status = 'completed')").await;
    worker.listen(support::worker::SETTLE).await;
    t.step("the Head of Product's turn completes", &mut worker, json!(null), rows(&db).await);

    let thread_fence = fence(&thread);
    worker.send(with(&thread_fence, json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "Only the changelog." } } }))).await;
    worker.send(with(&thread_fence, json!({ "type": "complete", "status": "completed", "summary": "Only the changelog." }))).await;
    let reply = worker.until(Some("lease")).await;
    t.step("the PM's answer starts the Head of Product's next turn", &mut worker, json!(null), rows(&db).await);

    worker.send(with(&fence(&reply), json!({ "type": "complete", "status": "completed", "summary": "Only the changelog is left." }))).await;
    wait_for(&db, "select count(*) = 2 from chat_turns where surface = 'supervisor' and status = 'completed'").await;
    worker.listen(support::worker::SETTLE).await;
    worker.send(with(&fenced, json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "late" } } }))).await;
    worker.until(Some("error")).await;
    t.step("the reply turn completes, and a stale lease is refused", &mut worker, json!(null), rows(&db).await);

    let answer = post(&server, "/api/voice/messages", json!({ "text": "What is going on with the release?", "requestKey": "voice-1", "about": { "kind": "project", "projectId": "proj_pm" } })).await;
    let spoken = worker.until(Some("lease")).await;
    t.step("a voice message reaches the agent", &mut worker, answer, rows(&db).await);

    worker.send(with(&fence(&spoken), json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "The release is" } } }))).await;
    wait_for(&db, "select exists (select 1 from events where chat_id = 'voice' and type = 'agent.message')").await;
    let stopped = post(&server, "/api/voice/stop", json!({})).await;
    worker.until(Some("cancel")).await;
    t.step("its draft is spoken, then it is stopped", &mut worker, stopped, rows(&db).await);

    worker.send(with(&fence(&spoken), json!({ "type": "complete", "status": "cancelled" }))).await;
    worker.until(Some("error")).await;
    t.step("the stopped turn's completion is stale", &mut worker, json!(null), rows(&db).await);

    let answer = post(&server, "/api/supervisor/messages", json!({ "text": "Ship it on Friday.", "requestKey": "hop-3", "projectId": "proj_pm" })).await;
    worker.until(Some("lease")).await;
    t.step("an instruction routed to the PM queues its turn", &mut worker, answer, rows(&db).await);

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn supervisor_turns_are_the_same_whichever_side_runs_them() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = transcript(&[("AUTOPILOT_WORKER_HUB", "typescript")]).await;
    let sides = [("rust hub, TypeScript turns", transcript(&[("AUTOPILOT_WORKER_HUB", "rust")]).await), ("rust turns", transcript(ALL_RUST).await)];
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

/// The two chats' routes with no worker online: each answer and the chat rows it leaves.
#[tokio::test(flavor = "multi_thread")]
async fn supervisor_routes() {
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, ALL_RUST).await;
    let db = database.pool().await;
    seed(&db).await;
    let chats = "select chat_surface, chat_id, type, payload from events where chat_surface is not null order by seq";
    let mut check = Check::new(&server, "supervisor-routes");

    for body in [
        json!({ "text": " ", "requestKey": "bad" }),
        json!({ "text": "Proceed", "requestKey": "bad", "sourceSeq": 4 }),
        json!({ "text": "How is everything?", "requestKey": "hop-1" }),
        json!({ "text": "How is everything?", "requestKey": "hop-1" }),
        json!({ "text": "Ship it", "requestKey": "hop-2", "projectId": "proj_gone" }),
        json!({ "text": "Proceed", "requestKey": "hop-3", "projectId": "proj_pm", "sourceSeq": 4 }),
        json!({ "text": "Ship it on Friday", "requestKey": "hop-4", "projectId": "proj_pm" }),
    ] {
        check.call("POST", "/api/supervisor/messages", Some(body)).await;
    }
    check.call("POST", "/api/supervisor/stop", Some(json!({}))).await;
    for body in [
        json!({ "text": "", "requestKey": "bad" }),
        json!({ "text": "Open it", "requestKey": "bad", "about": { "kind": "approval", "workstreamId": "ws_1" } }),
        json!({ "text": "Open it", "requestKey": "voice-0", "about": { "kind": "project", "projectId": "proj_gone" } }),
        json!({ "text": "What is going on?", "requestKey": "voice-1", "about": { "kind": "project", "projectId": "proj_pm" }, "view": { "screen": "planning" } }),
        json!({ "text": "What is going on?", "requestKey": "voice-1" }),
    ] {
        check.call("POST", "/api/voice/messages", Some(body)).await;
    }
    check.call("POST", "/api/voice/stop", Some(json!({}))).await;
    let rows = mask(&rows_json(&db, chats).await, &server.base, &data_dir.display().to_string());
    check.observe("the chat rows", None, (200, rows));

    let failures = check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
