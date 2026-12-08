//! A streamed agent message (Grok sends its answer token by token) is one
//! row in every transcript. The worker's growing `partial` messages go
//! through the worker socket as a real worker sends them; the control plane
//! keeps one stored row that grows in place, and the chat view the app renders
//! shows one entry under one key while it streams and the final text once
//! after. A full-message harness (Codex, Claude Code) keeps a row per message.

mod support;

use autopilot_contracts::runtime_identity::runtime_fingerprint;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::command;
use support::worker::{admit, fence, wait_for, with, Worker, KEY, RUNTIME, SETTLE};
use support::{start, Database, Server};

const WORDS: &[&str] = &["The ", "shared ", "rule ", "is ", "in ", "place."];
const ANSWER: &str = "The shared rule is in place.";

/// What the Grok adapter emits for one answer streamed a word at a time:
/// the text so far, `partial` while it grows, then the closed message.
fn streamed(words: &[&str]) -> Vec<Value> {
    let mut text = String::new();
    let mut events: Vec<Value> = words
        .iter()
        .map(|word| {
            text.push_str(word);
            json!({ "type": "agent.message", "payload": { "text": text, "partial": true } })
        })
        .collect();
    events.push(json!({ "type": "agent.message", "payload": { "text": text, "partial": false } }));
    events
}

/// The agent's text entries the chat view renders, with their keys.
async fn rendered(server: &Server, path: &str) -> Vec<(String, String)> {
    let (status, view) = server.call("GET", path, None).await;
    assert_eq!(status, 200, "{view}");
    view["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["role"] == "agent" && entry["kind"] == "text")
        .map(|entry| (entry["key"].as_str().unwrap_or("").to_string(), entry["text"].as_str().unwrap_or("").to_string()))
        .collect()
}

fn texts(entries: &[(String, String)]) -> Vec<&str> {
    entries.iter().map(|(_, text)| text.as_str()).collect()
}

async fn stored(db: &PgPool, chat_id: &str) -> Vec<String> {
    sqlx::query_scalar("select payload->>'text' from events where chat_id = $1 and type = 'agent.message' order by seq")
        .bind(chat_id)
        .fetch_all(db)
        .await
        .unwrap()
}

async fn queue_run(db: &PgPool, id: &str) {
    let mut tx = db.begin().await.unwrap();
    for statement in [
        format!("insert into workstreams (id, project_id, title, branch) values ('ws_{id}', 'proj_stream', '{id}', '{id}')"),
        format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
        format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'queued')"),
    ] {
        sqlx::query(&statement).execute(&mut *tx).await.unwrap();
    }
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streamed_workstream_message_is_one_row_and_full_messages_stay_their_own() {
    let database = Database::open().await.expect("pnpm install first");
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_stream', 'Stream', 'stream')").execute(&db).await.unwrap();
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue_run(&db, "run_grok").await;
    let fenced = fence(&worker.until(Some("lease")).await);
    let events = streamed(WORDS);
    let (growing, rest) = events.split_at(3);
    for event in growing {
        worker.send(with(&fenced, json!({ "type": "event", "event": event }))).await;
    }
    wait_for(&db, "select exists (select 1 from events where run_id = 'run_grok' and payload->>'text' = 'The shared rule ')").await;
    let live = rendered(&server, "/api/chat/workstream/ws_run_grok?limit=50").await;
    assert_eq!(texts(&live), ["The shared rule "], "while streaming: one row with the text so far");
    for event in rest {
        worker.send(with(&fenced, json!({ "type": "event", "event": event }))).await;
    }
    wait_for(&db, "select exists (select 1 from events where run_id = 'run_grok' and payload->>'partial' = 'false')").await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(stored(&db, "ws_run_grok").await, [ANSWER]);
    let settled = rendered(&server, "/api/chat/workstream/ws_run_grok?limit=50").await;
    assert_eq!(texts(&settled), [ANSWER]);
    assert_eq!(settled[0].0, live[0].0, "the row keeps its key as it grows, so it updates in place");

    // Codex and Claude Code send whole messages: each is its own row, even when one starts like the last.
    queue_run(&db, "run_codex").await;
    let fenced = fence(&worker.until(Some("lease")).await);
    for text in ["Done", "Done, and pushed."] {
        let event = json!({ "type": "agent.message", "payload": { "text": text } });
        worker.send(with(&fenced, json!({ "type": "event", "event": event }))).await;
    }
    wait_for(&db, "select count(*) = 2 from events where run_id = 'run_codex' and type = 'agent.message'").await;
    assert_eq!(texts(&rendered(&server, "/api/chat/workstream/ws_run_codex?limit=50").await), ["Done", "Done, and pushed."]);

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streamed_planning_message_is_one_row() {
    let database = Database::open().await.expect("pnpm install first");
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_pm', 'Release', 'release')",
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_pm', 'proj_pm', 'Project manager', 'pm')",
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name, created_at) values ('prof_claude', 'claude', 'Work', now() - interval '1 day')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install',
            '{\"v\": 1, \"alg\": \"xchacha20poly1305-ietf\", \"nonce\": \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let capabilities = json!({
        "protocol": 2, "adapters": ["claude"], "maxConcurrent": 2, "workspaces": ["shared"],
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
    let send = json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "text": "Plan the release", "requestKey": "req-plan" });
    let (status, answer) = server.call("POST", "/api/commands", Some(&command("chat.send", send))).await;
    assert_eq!(status, 200, "{answer}");
    let lease = worker.until(Some("lease")).await;
    let fenced = json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": "planning" });

    for event in streamed(WORDS) {
        worker.send(with(&fenced, json!({ "type": "event", "event": event }))).await;
    }
    wait_for(&db, &format!("select exists (select 1 from events where chat_id = 'pconv_pm' and type = 'agent.message' and payload->>'text' = '{ANSWER}')")).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(stored(&db, "pconv_pm").await, [ANSWER]);
    assert_eq!(texts(&rendered(&server, "/api/chat/planning/pconv_pm?limit=50").await), [ANSWER]);

    drop(server);
    db.close().await;
    database.close().await;
}
