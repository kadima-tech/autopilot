//! The chat engine's first moved half answers as recorded: `GET
//! /api/chat/:surface/:id` for the workstream and design chats (the planning
//! and supervisor chats are forwarded), and `chat.harness.select`,
//! `chat.pending.update` and `chat.pending.remove`, with their refusals, the
//! rows each leaves and the `{ kind: "chat" }` hint `/api/stream` delivers
//! after each. See `tests/support/parity.rs` and `docs/server.md`.

mod support;

use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use support::parity::{command, normalize, rows_json, Check};
use support::{start, Database, Server, TOKEN};

#[tokio::test(flavor = "multi_thread")]
async fn chats_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let mut failures = Vec::new();
    failures.extend(reads(&server, &db).await);
    failures.extend(commands(&server, &db).await);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

async fn run(db: &sqlx::PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// One stored chat row: surface, chat, turn, type, payload and minute.
fn event(surface: &str, chat: &str, turn: Option<&str>, kind: &str, payload: Value, minute: u32) -> String {
    let turn = turn.map_or("null".to_string(), |turn| format!("'{turn}'"));
    let workstream = if surface == "workstream" { format!("'{chat}'") } else { "null".to_string() };
    let run = if surface == "workstream" { turn.clone() } else { "null".to_string() };
    format!(
        "insert into events (workstream_id, run_id, type, payload, created_at, chat_surface, chat_id, turn_id)
         values ({workstream}, {run}, '{kind}', '{}'::jsonb, '2026-11-20T10:{minute:02}:00Z', '{surface}', '{chat}', {turn})",
        payload.to_string().replace('\'', "''")
    )
}

async fn seed(db: &sqlx::PgPool) {
    run(db, &[
        "insert into projects (id, name, slug) values ('proj_chat', 'Chats', 'chats')",
        "insert into workstreams (id, project_id, title, branch, version) values
           ('ws_chat', 'proj_chat', 'Login loop', 'login-loop', 7),
           ('ws_wait', 'proj_chat', 'Waiting work', 'waiting-work', 2)",
        "insert into tasks (id, workstream_id, title) values
           ('task_chat', 'ws_chat', 'Fix the login loop'),
           ('task_answer', 'ws_chat', 'Answer the PM'),
           ('task_wait', 'ws_wait', 'Wait')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, created_at) values
           ('run_chat', 'task_chat', 'ws_chat', 'codex', 'gpt-5', 'completed', '2026-11-20T10:00:00Z'),
           ('run_answer', 'task_answer', 'ws_chat', 'codex', '', 'completed', '2026-11-20T10:20:00Z'),
           ('run_chat2', 'task_chat', 'ws_chat', 'codex', 'gpt-5', 'leased', '2026-11-20T10:30:00Z')",
        "insert into runs (id, task_id, workstream_id, adapter, status, waiting, error, created_at) values
           ('run_wait', 'task_wait', 'ws_wait', 'claude', 'queued', 'No computer offers claude.', 'earlier failure', '2026-11-20T09:00:00Z')",
        "insert into agent_threads (id, project_id, asker_kind, asker_surface, asker_chat_id, asker_name, answerer_kind, answerer_id,
                                    answerer_surface, answerer_chat_id, answerer_name) values
           ('athr_chat', 'proj_chat', 'pm', 'planning', 'pconv_chat', 'Chats PM', 'workstream', 'ws_chat', 'workstream', 'ws_chat',
            'Worker: Login loop')",
        "insert into agent_exchanges (id, thread_id, request_key, question, status, answer, answer_turn_id, created_at, answered_at) values
           ('aex_chat', 'athr_chat', 'k1', 'What is the status?', 'answered', 'Tests pass.', 'run_answer', '2026-11-20T10:15:00Z', '2026-11-20T10:25:00Z'),
           ('aex_fail', 'athr_chat', 'k2', 'And the deploy?', 'failed', null, null, '2026-11-20T10:26:00Z', '2026-11-20T10:27:00Z'),
           ('aex_wait', 'athr_chat', 'k3', 'Anything else?', 'waiting', null, null, '2026-11-20T10:28:00Z', null)",
        "insert into planning_conversations (id, project_id, title, kind) values
           ('pconv_chat', 'proj_chat', 'Chats PM', 'pm'),
           ('pconv_break', 'proj_chat', 'A breakout', 'breakout')",
        "insert into project_tasks (id, project_id, title, kind) values ('ptask_dchat', 'proj_chat', 'Design: login', 'design')",
        "insert into design_reviews (id, project_id, project_task_id, title, brief, mode, stage, created_at, updated_at) values
           ('dreview_chat', 'proj_chat', 'ptask_dchat', 'Login screen', 'Make the login calmer.', 'html-prototype', 'brief',
            '2026-11-20T09:30:00Z', '2026-11-20T10:40:00Z')",
        r##"insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason, created_at) values
           ('dver_chat_brief', 'dreview_chat', 'brief', 1,
            '{"kind":"brief","format":"markdown","title":"Login brief","body":"# Brief\n\nUsers loop at login."}'::jsonb,
            'html-prototype', 'claude', 'Ready.', '2026-11-20T10:05:00Z')"##,
        "insert into chat_turns (id, surface, chat_id, review_id, status, adapter, model, error, data, created_at) values
           ('dturn_chat', 'design', 'dreview_chat', 'dreview_chat', 'failed', 'claude', 'opus', 'Harness crashed', '{\"stage\":\"brief\"}',
            '2026-11-20T10:01:00Z')",
        "insert into chat_harness_choices (surface, chat_id, adapter, profile_id, model) values ('design', 'dreview_chat', 'claude', null, 'opus')",
        "insert into chat_pending_messages (id, surface, chat_id, request_key, position, text, attachments, mode, status, error, created_at, updated_at) values
           ('pmsg_queue', 'workstream', 'ws_chat', 'r1', 1, 'Also check logout', '[]', 'queue', 'pending', null, '2026-11-20T10:31:00Z', '2026-11-20T10:31:00Z'),
           ('pmsg_failed', 'workstream', 'ws_chat', 'r2', 2, 'Retry this', '[{\"id\":\"att_x\",\"name\":\"a.png\"}]', 'steer', 'failed', 'Could not start', '2026-11-20T10:32:00Z', '2026-11-20T10:33:00Z'),
           ('pmsg_text', 'workstream', 'ws_chat', 'r3', 3, 'Third', '\"[]\"', 'queue', 'pending', null, '2026-11-20T10:34:00Z', '2026-11-20T10:34:00Z'),
           ('pmsg_done', 'workstream', 'ws_chat', 'r4', 4, 'Delivered already', '[]', 'queue', 'delivered', null, '2026-11-20T10:35:00Z', '2026-11-20T10:35:00Z'),
           ('pmsg_gone', 'workstream', 'ws_chat', 'r5', 5, 'Removed already', '[]', 'queue', 'removed', null, '2026-11-20T10:36:00Z', '2026-11-20T10:36:00Z'),
           ('pmsg_plan', 'planning', 'pconv_chat', 'r6', 1, 'For the PM', '[]', 'queue', 'pending', null, '2026-11-20T10:37:00Z', '2026-11-20T10:37:00Z')",
    ])
    .await;
    let rows = [
        event("workstream", "ws_chat", None, "task.created", json!({ "taskId": "task_chat", "title": "Fix the login loop", "prompt": "Fix the login loop" }), 0),
        event("workstream", "ws_chat", Some("run_chat"), "agent.thinking", json!({ "text": "Reading the session code" }), 1),
        event("workstream", "ws_chat", Some("run_chat"), "tool.call", json!({ "name": "bash", "args": { "command": "cargo test" }, "status": "completed" }), 2),
        event("workstream", "ws_chat", Some("run_chat"), "run.progress", json!({ "message": "Running tests" }), 3),
        event("workstream", "ws_chat", Some("run_chat"), "agent.message", json!({ "text": "The redirect loops on expiry.", "final": true }), 4),
        event("workstream", "ws_chat", Some("run_chat"), "user.message", json!({ "text": "What did you change?" }), 10),
        event("workstream", "ws_chat", Some("run_chat"), "user.message", json!({
            "text": "What is the status?", "from": { "kind": "agent", "role": "pm", "name": "Chats PM" },
            "agentThread": { "threadId": "athr_chat", "exchangeId": "aex_chat", "extra": 1 },
        }), 15),
        event("workstream", "ws_chat", Some("run_chat"), "user.message", json!({ "text": "Gone", "agentThread": { "threadId": "athr_gone", "exchangeId": "aex_gone" } }), 16),
        event("workstream", "ws_chat", None, "task.created", json!({ "taskId": "task_answer", "title": "Answer the PM" }), 20),
        event("workstream", "ws_chat", Some("run_answer"), "agent.message", json!({ "text": "Tests pass.", "final": true }), 21),
        event("workstream", "ws_chat", Some("run_answer"), "user.message", json!({ "text": "Kept though it is the answer's turn" }), 22),
        event("workstream", "ws_chat", Some("run_chat2"), "agent.thinking", json!({ "text": "Looking at logout" }), 30),
        event("workstream", "ws_chat", Some("run_chat2"), "tool.call", json!({ "name": "read", "args": { "path": "src/session.rs" } }), 31),
        event("workstream", "ws_chat", Some("run_chat2"), "file.changed", json!({ "path": "src/session.rs", "change": "modified" }), 32),
        event("design", "dreview_chat", Some("dturn_chat"), "user.message", json!({ "text": "Make it blue" }), 1),
        event("design", "dreview_chat", Some("dturn_chat"), "agent.thinking", json!({ "text": "Choosing a palette" }), 2),
        event("design", "dreview_chat", Some("dturn_chat"), "tool.call", json!({ "name": "write", "args": { "path": "brief.md" } }), 3),
        event("design", "dreview_chat", Some("dturn_chat"), "agent.message", json!({ "text": "Here is a blue brief.", "final": true }), 6),
    ];
    run(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
}

async fn seq_of(db: &sqlx::PgPool, chat: &str, kind: &str, minute: u32) -> i64 {
    sqlx::query_scalar(&format!(
        "select seq from events where chat_id = '{chat}' and type = '{kind}' and created_at = '2026-11-20T10:{minute:02}:00Z'"
    ))
    .fetch_one(db)
    .await
    .unwrap()
}

async fn reads(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "chat_reads");
    let thinking = seq_of(db, "ws_chat", "agent.thinking", 30).await;
    let question = seq_of(db, "ws_chat", "user.message", 15).await;
    let design_message = seq_of(db, "dreview_chat", "agent.message", 6).await;
    let paths = [
        "/api/chat/workstream/ws_chat".to_string(),
        "/api/chat/workstream/ws_chat?limit=2".to_string(),
        format!("/api/chat/workstream/ws_chat?limit=2&before={thinking}"),
        format!("/api/chat/workstream/ws_chat?before={question}"),
        "/api/chat/workstream/ws_wait".to_string(),
        "/api/chat/design/dreview_chat".to_string(),
        format!("/api/chat/design/dreview_chat?before={design_message}&limit=1"),
        "/api/chat/workstream/ws_missing".to_string(),
        "/api/chat/design/dreview_missing".to_string(),
        "/api/chat/nope/ws_chat".to_string(),
        "/api/chat/workstream/ws_chat?limit=0".to_string(),
        "/api/chat/workstream/ws_chat?limit=1001".to_string(),
        "/api/chat/workstream/ws_chat?before=abc".to_string(),
        "/api/chat/workstream/ws_chat?before=1.5".to_string(),
        "/api/chat/workstream/ws_chat?before=0".to_string(),
        "/api/chat/planning/pconv_chat".to_string(),
        "/api/chat/breakout/pconv_chat".to_string(),
    ];
    for path in paths {
        check.same("GET", &path, None).await;
    }
    check.finish()
}

/// An open `/api/stream`'s messages, after its snapshot.
struct Stream {
    messages: mpsc::UnboundedReceiver<Value>,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn open_stream(server: &Server) -> Stream {
    let mut response = server.http.get(format!("{}/api/stream", server.base)).bearer_auth(TOKEN).send().await.expect("opening the stream");
    assert_eq!(response.status(), 200);
    let (sender, messages) = mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        let mut buffer = String::new();
        while let Ok(Some(chunk)) = response.chunk().await {
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buffer.find("\n\n") {
                let block: String = buffer.drain(..end + 2).collect();
                let data: Vec<&str> = block.lines().filter_map(|line| line.strip_prefix("data: ")).collect();
                if data.is_empty() {
                    continue;
                }
                let message: Value = serde_json::from_str(&data.join("\n")).unwrap_or(Value::Null);
                if sender.send(message).is_err() {
                    return;
                }
            }
        }
    });
    let mut stream = Stream { messages, reader };
    loop {
        let message = tokio::time::timeout(Duration::from_secs(30), stream.messages.recv()).await.expect("no snapshot").expect("stream closed");
        if message["kind"] == "snapshot" {
            return stream;
        }
    }
}

impl Stream {
    /// What arrived after a write, until the stream has been quiet a while.
    async fn after_write(&mut self) -> Vec<Value> {
        let mut messages = Vec::new();
        let mut wait = Duration::from_secs(3);
        while let Ok(Some(message)) = tokio::time::timeout(wait, self.messages.recv()).await {
            messages.push(normalize(&message, true));
            wait = Duration::from_millis(1500);
        }
        messages
    }
}

async fn commands(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "chat_commands");
    let mut stream = open_stream(server).await;
    let plan = json!({ "surface": "planning", "id": "pconv_chat" });
    let ws = json!({ "surface": "workstream", "id": "ws_chat" });
    let bodies = [
        command("chat.harness.select", json!({ "ref": plan, "adapter": " codex ", "model": "gpt-5", "profileId": "prof_chat" })),
        command("chat.harness.select", json!({ "ref": plan, "adapter": "claude", "model": "  " })),
        command("chat.harness.select", json!({ "ref": { "surface": "supervisor", "id": "head-of-product" }, "adapter": "claude" })),
        command("chat.harness.select", json!({ "ref": { "surface": "design", "id": "dreview_chat" }, "adapter": null })),
        command("chat.harness.select", json!({ "ref": { "surface": "breakout", "id": "pconv_chat" }, "adapter": "claude" })),
        command("chat.harness.select", json!({ "ref": { "surface": "breakout", "id": "pconv_break" }, "profileId": "prof_chat" })),
        command("chat.harness.select", json!({ "ref": ws, "adapter": "claude" })),
        command("chat.harness.select", json!({ "ref": { "surface": "supervisor", "id": "nobody" }, "adapter": "claude" })),
        command("chat.harness.select", json!({ "ref": plan, "adapter": "" })),
        command("chat.pending.update", json!({ "ref": ws, "id": "pmsg_queue", "text": "  Also check logout, please  " })),
        command("chat.pending.update", json!({ "ref": ws, "id": "pmsg_failed", "mode": "queue" })),
        command("chat.pending.update", json!({ "ref": ws, "id": "pmsg_done", "text": "Too late" })),
        command("chat.pending.update", json!({ "ref": ws, "id": "pmsg_gone", "text": "Too late" })),
        command("chat.pending.update", json!({ "ref": ws, "id": "pmsg_missing", "text": "Nobody" })),
        command("chat.pending.update", json!({ "ref": ws, "id": "pmsg_plan", "text": "Wrong chat" })),
        command("chat.pending.update", json!({ "ref": { "surface": "design", "id": "dreview_chat" }, "id": "pmsg_queue", "text": "x" })),
        command("chat.pending.update", json!({ "ref": { "surface": "workstream", "id": "ws_missing" }, "id": "pmsg_queue", "text": "x" })),
        command("chat.pending.update", json!({ "ref": ws, "id": "pmsg_queue", "text": "   " })),
        command("chat.pending.remove", json!({ "ref": plan, "id": "pmsg_plan" })),
        command("chat.pending.remove", json!({ "ref": plan, "id": "pmsg_plan" })),
        command("chat.pending.remove", json!({ "ref": { "surface": "canvas", "id": "pconv_chat" }, "id": "pmsg_text" })),
        command("chat.pending.remove", json!({ "ref": ws, "id": "pmsg_text" })),
    ];
    for (index, body) in bodies.into_iter().enumerate() {
        check.same("POST", "/api/commands", Some(body)).await;
        let announced = stream.after_write().await;
        check.observe(&format!("announced after command {index}"), None, (200, json!(announced)));
    }
    for (step, sql) in [
        ("the harness choices", "select surface, chat_id, adapter, profile_id, model from chat_harness_choices order by surface, chat_id"),
        ("the pending messages", "select id, surface, chat_id, text, mode, status, error from chat_pending_messages order by id"),
    ] {
        check.observe(step, None, (200, rows_json(db, sql).await));
    }
    check.finish()
}
