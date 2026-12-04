//! The voice tools, the voice fast tiers, `GET /api/voice/turns` and a
//! worker's answer to an agent thread are the same whichever side runs them.
//!
//! `voice-tools` calls the voice agent's and the Head of Product's tools with
//! running turns' tokens (every refusal, each tool, the confirmation gate),
//! then speaks to the fast tiers with Jev stubbed: a spoken "yes" carrying
//! out the confirmed stop, a "no" declining a confirmed decision, Jev's
//! choice of an offered action (the request Jev received is compared too)
//! and Jev escalating to the agent. It is recorded from the TypeScript
//! `VoiceService` (default switches) and held to that recording with
//! `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`.
//!
//! `agent_threads_hear_a_run_end_the_same_way` stops the run a PM's question
//! to a worker is waiting on: the question fails with the run's end, the
//! asking PM is woken (with no PM harness online, its turn is refused alike),
//! and the worker's next waiting question is handed over as a follow-up run,
//! with the same rows under each control plane.

mod support;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::http_stub::{self, Stub};
use support::parity::{records_here, rows_json, Check};
use support::worker::{wait_for, SETTLE};
use support::{start_with, Database, Side};

const GROUP: &str = "voice-tools";
const ALL_RUST: &[(&str, &str)] = &[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust")];
const VOICE_TOKEN: &str = "voice-tool-token-0123456789";
const HEAD_TOKEN: &str = "head-tool-token-0123456789";

static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(sturn|pturn|pconv|athread|aex|run|task|pmsg|apv)_[0-9a-f]{10}\b").unwrap());
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})").unwrap());
/// How long a step took, which no two runs share.
const CLOCKS: &[&str] = &["ms", "total", "fast", "jev"];
/// Random by design.
const SECRETS: &[&str] = &["confirmationKey", "key"];

fn mask(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let clock = CLOCKS.contains(&key.as_str()) && value.is_number();
                    let secret = SECRETS.contains(&key.as_str()) && value.is_string();
                    (key.clone(), if clock || secret { json!("<generated>") } else { mask(value) })
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(mask).collect()),
        Value::String(text) => {
            let text = GENERATED.replace_all(text, "$1_<generated>");
            json!(TIMESTAMP.replace_all(&text, "<time>"))
        }
        other => other.clone(),
    }
}

/// What Jev answers for a spoken command: the waiting items for "what is waiting", else escalate.
fn jev(_method: &str, _target: &str, body: &str) -> (u16, String) {
    let choice = if body.contains("What is waiting on me") { "answer:pending" } else { "escalate" };
    (200, json!({ "code": 0, "data": { "result": { "answers": { "intent": { "type": "choice", "choice": choice, "confidence": 0.9 } } } } }).to_string())
}

async fn seed(db: &PgPool) {
    for statement in [
        "insert into projects (id, name, slug, description) values ('proj_pm', 'Release', 'release', 'Ship the release')",
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_pm', 'proj_pm', 'Project manager', 'pm')",
        "insert into project_tasks (id, project_id, title, external_identifier, status) values ('ptask_login', 'proj_pm', 'Fix the login page', 'REL-7', 'planned')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_login', 'proj_pm', 'Login fix', 'login')",
        "insert into tasks (id, workstream_id, title) values ('task_login', 'ws_login', 'Fix the login page')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_login', 'task_login', 'ws_login', 'claude', 'running')",
        r#"insert into approvals (id, workstream_id, action, scope, status, requested_at) values
             ('apv_tool', 'ws_login', 'tool', '{"tool": "Bash", "rule": "npm publish"}', 'pending', now() - interval '1 hour')"#,
        "insert into configuration_requests (id, project_id, conversation_id, request_key, name, purpose, required, created_at)
           values ('cfg_npm', 'proj_pm', 'pconv_pm', 'cfg-1', 'NPM_TOKEN', 'publishing the package', true, now() - interval '2 hours')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// A running turn on the supervisor surface holding `token`, as a grant leaves it.
async fn running_turn(db: &PgPool, id: &str, chat_id: &str, token: &str) {
    sqlx::query(
        "insert into chat_turns (id, surface, chat_id, request_key, status, adapter, model, token, expires_at, started_at, data)
         values ($1, 'supervisor', $2, $1, 'running', 'claude', 'claude/sonnet', $3, now() + interval '1 hour', now(), '{\"projectIds\": [\"proj_pm\"]}'::jsonb)",
    )
    .bind(id)
    .bind(chat_id)
    .bind(token)
    .execute(db)
    .await
    .unwrap();
}

async fn end_turn(db: &PgPool, id: &str) {
    sqlx::query("update chat_turns set status = 'completed', finished_at = now() where id = $1").bind(id).execute(db).await.unwrap();
}

async fn rows(db: &PgPool) -> Value {
    json!({
        "turns": rows_json(db, "select surface, chat_id, request_key, status, summary, error, data from chat_turns order by created_at, id").await,
        "events": rows_json(db, "select chat_surface, chat_id, type, payload, actor_id from events where chat_surface is not null order by seq").await,
        "runs": rows_json(db, "select id, status from runs order by id").await,
        "approvals": rows_json(db, "select id, status from approvals order by id").await,
        "threads": rows_json(db, "select t.asker_kind, t.asker_chat_id, t.answerer_kind, e.question, e.status, e.answer, e.error from agent_threads t join agent_exchanges e on e.thread_id = t.id order by e.created_at").await,
    })
}

async fn tool(check: &mut Check<'_>, token: &str, key: &str, input: Value) {
    let path = format!("/api/voice/tools/{key}");
    let body = json!({ "input": input });
    let (status, answer) = check.server.call_with(check.side(), "POST", &path, Some(&body), &[("authorization", &format!("Bearer {token}"))]).await;
    check.observe(&format!("POST {path}"), Some(mask(&body)), (status, mask(&answer)));
}

async fn speak(check: &mut Check<'_>, db: &PgPool, text: &str, key: &str) {
    let body = json!({ "text": text, "requestKey": key });
    let (status, answer) = check.server.call(check.side(), "POST", "/api/voice/messages", Some(&body)).await;
    check.observe("POST /api/voice/messages", Some(body), (status, mask(&answer)));
    check.observe("the rows", None, (200, mask(&rows(db).await)));
}

/// The group against one control plane; the failures, or none while recording elsewhere.
async fn voice_tools(envs: &[(&str, &str)], value: &str) -> Vec<String> {
    if !records_here(GROUP, value) {
        return Vec::new();
    }
    let stub: Stub = http_stub::serve(jev).await;
    let jev_url = stub.url();
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let mut env: Vec<(&str, &str)> = envs.to_vec();
    env.extend([("JEV_API_URL", jev_url.as_str()), ("JEV_API_KEY", "jev-test-key"), ("JEV_TIMEOUT_MS", "5000")]);
    let server = start_with(&data_dir, &database.url, &env).await;
    let db = database.pool().await;
    seed(&db).await;
    running_turn(&db, "sturn_voice", "voice", VOICE_TOKEN).await;
    running_turn(&db, "sturn_head", "head-of-product", HEAD_TOKEN).await;
    let mut check = Check::new(&server, GROUP);

    tool(&mut check, "not-a-token", "status", json!({})).await;
    tool(&mut check, VOICE_TOKEN, "ask_pm", json!({ "projectId": "proj_pm", "question": "Why?" })).await;
    tool(&mut check, HEAD_TOKEN, "start_work", json!({ "projectId": "proj_pm", "taskId": "REL-7" })).await;
    tool(&mut check, VOICE_TOKEN, "status", json!({})).await;
    tool(&mut check, VOICE_TOKEN, "status", json!({ "projectId": "proj_gone" })).await;
    tool(&mut check, VOICE_TOKEN, "status", json!({ "projectId": "proj_pm" })).await;
    tool(&mut check, VOICE_TOKEN, "status", json!({ "taskId": "rel-7" })).await;
    tool(&mut check, VOICE_TOKEN, "status", json!({ "workstreamId": "ws_login" })).await;
    tool(&mut check, VOICE_TOKEN, "status", json!({ "query": "login page" })).await;
    tool(&mut check, VOICE_TOKEN, "pending", json!({})).await;
    tool(&mut check, VOICE_TOKEN, "pending", json!({ "projectId": "proj_pm" })).await;
    tool(&mut check, VOICE_TOKEN, "show", json!({ "target": { "kind": "task", "taskId": "ptask_login" }, "reason": "x" })).await;
    tool(&mut check, VOICE_TOKEN, "show", json!({ "target": { "kind": "workstream", "workstreamId": "ws_login" }, "reason": "The work" })).await;
    tool(&mut check, VOICE_TOKEN, "stop_work", json!({})).await;
    tool(&mut check, VOICE_TOKEN, "stop_work", json!({ "runId": "run_gone" })).await;
    tool(&mut check, VOICE_TOKEN, "decide", json!({ "target": { "kind": "project", "projectId": "proj_pm" }, "decision": "approve" })).await;
    tool(&mut check, VOICE_TOKEN, "decide", json!({ "target": { "kind": "approval", "workstreamId": "ws_login", "approvalId": "apv_tool" }, "decision": "maybe" })).await;
    tool(&mut check, VOICE_TOKEN, "start_work", json!({ "projectId": "proj_pm", "taskId": "REL-7", "objective": "Fix it" })).await;
    let key: String = sqlx::query_scalar::<_, Option<String>>("select data->'confirmations'->0->>'key' from chat_turns where id = 'sturn_voice'").fetch_one(&db).await.unwrap().unwrap_or_default();
    tool(&mut check, VOICE_TOKEN, "start_work", json!({ "projectId": "proj_pm", "taskId": "REL-7", "objective": "Fix it", "confirmationKey": key })).await;
    tool(&mut check, VOICE_TOKEN, "start_work", json!({ "projectId": "proj_pm", "taskId": "REL-7", "confirmationKey": key })).await;
    tool(&mut check, VOICE_TOKEN, "start_work", json!({ "projectId": "proj_pm", "taskId": "REL-7", "confirmationKey": "nope" })).await;
    tool(&mut check, VOICE_TOKEN, "instruct_pm", json!({ "projectId": "proj_pm", "text": "Ship it on Friday." })).await;
    tool(&mut check, VOICE_TOKEN, "instruct_pm", json!({ "projectId": "proj_pm", "text": "Ship it on Friday." })).await;
    tool(&mut check, HEAD_TOKEN, "ask_pm", json!({ "projectId": "proj_pm", "question": "What is left before the release?" })).await;
    tool(&mut check, HEAD_TOKEN, "ask_pm", json!({ "projectId": "proj_pm", "question": "And after it?" })).await;
    tool(&mut check, VOICE_TOKEN, "stop_work", json!({ "workstreamId": "ws_login" })).await;
    check.observe("the rows", None, (200, mask(&rows(&db).await)));

    end_turn(&db, "sturn_voice").await;
    end_turn(&db, "sturn_head").await;
    speak(&mut check, &db, "Okay, yes please.", "voice-yes").await;

    running_turn(&db, "sturn_decide", "voice", "decide-tool-token-0123456789").await;
    tool(&mut check, "decide-tool-token-0123456789", "decide", json!({ "target": { "kind": "approval", "workstreamId": "ws_login", "approvalId": "apv_tool" }, "decision": "approve" })).await;
    end_turn(&db, "sturn_decide").await;
    speak(&mut check, &db, "No.", "voice-no").await;
    speak(&mut check, &db, "What is waiting on me?", "voice-pending").await;
    speak(&mut check, &db, "Summarise the week across every project.", "voice-agent").await;
    let asked: Vec<Value> = stub.received().into_iter().map(|request| request["body"].clone()).collect();
    check.observe("what Jev was asked", None, (200, mask(&json!(asked))));
    for limit in ["", "?limit=2", "?limit=abc", "?limit=-4"] {
        let path = format!("/api/voice/turns{limit}");
        let answer = check.server.call(check.side(), "GET", &path, None).await;
        check.observe(&format!("GET {path}"), None, (answer.0, mask(&answer.1)));
    }

    let failures = check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    failures
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_tools_are_the_same_whichever_side_runs_them() {
    if Database::open().await.is_none() {
        return;
    }
    let mut failures = voice_tools(&[], "typescript").await;
    failures.extend(voice_tools(ALL_RUST, "rust").await.into_iter().map(|failure| format!("all rust: {failure}")));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A PM's question waiting on a run that is stopped, and one queued behind it.
async fn threads(envs: &[(&str, &str)]) -> Value {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    seed(&db).await;
    for statement in [
        "insert into agent_threads (id, project_id, asker_kind, asker_surface, asker_chat_id, asker_name, answerer_kind, answerer_id, answerer_surface, answerer_chat_id, answerer_name)
           values ('athread_ws', 'proj_pm', 'pm', 'planning', 'pconv_pm', 'Release PM', 'workstream', 'ws_login', 'workstream', 'ws_login', 'Worker: Login fix')",
        "insert into agent_threads (id, project_id, asker_kind, asker_surface, asker_chat_id, asker_name, answerer_kind, answerer_id, answerer_surface, answerer_chat_id, answerer_name)
           values ('athread_ws2', 'proj_pm', 'head_of_product', 'supervisor', 'head-of-product', 'Head of Product', 'workstream', 'ws_login', 'workstream', 'ws_login', 'Worker: Login fix')",
        "insert into agent_exchanges (id, thread_id, request_key, question, status, answer_turn_id, created_at)
           values ('aex_asked', 'athread_ws', 'q1', 'Is the fix pushed?', 'asked', 'run_login', now() - interval '2 minutes')",
        "insert into agent_exchanges (id, thread_id, request_key, question, status, created_at)
           values ('aex_waiting', 'athread_ws2', 'q2', 'What did you change?', 'waiting', now() - interval '1 minute')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&json!({ "type": "run.cancel", "payload": { "runId": "run_login" } }))).await;
    wait_for(&db, "select exists (select 1 from agent_exchanges where id = 'aex_waiting' and status <> 'waiting')").await;
    wait_for(&db, "select exists (select 1 from agent_exchanges where id = 'aex_asked' and status <> 'asked')").await;
    // Waking the asking PM fails on both sides alike: no computer offers a PM harness here.
    tokio::time::sleep(SETTLE).await;
    let transcript = json!({
        "answer": { "status": status, "answer": answer },
        "threads": rows_json(&db, "select e.id, e.status, e.answer, e.error, e.answer_turn_id is null as unanswered from agent_exchanges e order by e.created_at").await,
        "replies": rows_json(&db, "select chat_surface, chat_id, type, payload from events where type in ('agent.reply', 'user.message') order by seq").await,
        "runs": rows_json(&db, "select workstream_id, status from runs order by created_at").await,
        "turns": rows_json(&db, "select surface, chat_id, status, data from chat_turns order by created_at").await,
    });
    drop(server);
    db.close().await;
    database.close().await;
    mask(&transcript)
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_threads_hear_a_run_end_the_same_way() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = threads(&[]).await;
    for (name, envs) in [("all rust", ALL_RUST), ("all rust with the Rust stream", &[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust"), ("AUTOPILOT_STREAM", "rust")][..])] {
        let rust = threads(envs).await;
        assert_eq!(
            typescript,
            rust,
            "{name} differs\n typescript: {}\n {name}: {}",
            serde_json::to_string_pretty(&typescript).unwrap(),
            serde_json::to_string_pretty(&rust).unwrap()
        );
    }
}
