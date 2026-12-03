//! The chat engine's moved half answers as recorded: `GET
//! /api/chat/:surface/:id` for every chat, `GET /api/planning/conversations/:id`
//! (with the delegations a planning read reconciles: the rows, the
//! `action.superseded` events and what `/api/stream` delivers), `GET
//! /api/supervisor`, and `chat.harness.select`, `chat.pending.update` and
//! `chat.pending.remove`, with their refusals, the rows each leaves and the
//! `{ kind: "chat" }` hint `/api/stream` delivers after each. See
//! `tests/support/parity.rs` and `docs/server.md`.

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
    seed_planning(&db).await;
    failures.extend(planning_reads(&server, &db).await);
    failures.extend(supervisor_reads(&server, &db).await);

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

/// A PM report event's payload, as the reporter writes it.
fn report(key: &str, kind: &str, workstream: &str, attention: Option<&str>, occurred_at: &str, text: &str) -> Value {
    json!({
        "dedupeKey": key, "kind": kind,
        "disposition": if kind == "completed" { "informational" } else { "decision_required" },
        "title": format!("{kind} report"), "happened": "Something happened.", "means": "It means something.",
        "userAction": if kind == "completed" { Value::Null } else { json!("Decide.") },
        "workstreamId": workstream, "workstreamTitle": format!("Work {workstream}"), "attentionKey": attention,
        "sourceSeq": 1, "occurredAt": occurred_at, "text": text, "unknownKey": "dropped",
    })
}

/// The PM, breakout, canvas and supervisor chats: delegations to reconcile,
/// cards, breakouts, refinement sessions and PM reports.
async fn seed_planning(db: &sqlx::PgPool) {
    let delegate = |task: &str| json!({ "kind": "delegate", "taskId": task, "objective": format!("Work on {task}"), "constraints": [], "risk": "low" }).to_string();
    let refine = json!({
        "kind": "refine_note", "sessionId": "nrs_open", "noteId": "pnote_one", "intent": "create", "title": "Ticket from the note",
        "outcome": "Users stay signed in.", "boundaries": "Login only.", "acceptanceCriteria": "No loop.", "status": "backlog",
        "designDecision": "not_required", "designReason": "Small change.",
    })
    .to_string();
    let actions = format!(
        "insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason, expected_updated_at, project_task_id,
                                       actor_kind, actor_id, actor_name, status, result, created_at) values
           ('pact_a_old', 'pconv_plan', 'pturn_plan', 'k1', '{a}', 'Start A', null, 'ptask_a', null, null, null, 'pending', null, '2026-11-20T10:01:00Z'),
           ('pact_a_new', 'pconv_plan', 'pturn_plan', 'k2', '{a}', 'Start A again', null, 'ptask_a', null, null, null, 'pending', null, '2026-11-20T10:02:00Z'),
           ('pact_b', 'pconv_plan', 'pturn_plan', 'k3', '{b}', 'Start B', null, 'ptask_b', null, null, null, 'pending', null, '2026-11-20T10:03:00Z'),
           ('pact_c', 'pconv_mcp', 'pturn_plan', 'k4', '{c}', 'Start C', '2026-11-01T00:00:00Z', 'ptask_c', 'mcp', 'mcpc_1', 'Cursor', 'pending', null, '2026-11-20T10:04:00Z'),
           ('pact_create', 'pconv_plan', 'pturn_plan', 'k5', '{{\"kind\":\"create_task\",\"title\":\"A new ticket\",\"objective\":\"\",\"status\":\"backlog\"}}', 'Add it', null, null, 'mcp', 'mcpc_1', null, 'pending', null, '2026-11-20T10:05:00Z'),
           ('pact_done', 'pconv_plan', 'pturn_plan', 'k6', '{{\"kind\":\"update_task\",\"taskId\":\"ptask_a\",\"title\":\"A, renamed\"}}', 'Rename', null, 'ptask_a', null, null, null, 'applied', '{{\"ok\":true,\"taskId\":\"ptask_a\"}}', '2026-11-20T10:06:00Z'),
           ('pact_refine', 'pconv_plan', 'pturn_plan', 'k7', '{refine}', 'From the note', null, null, null, null, null, 'pending', null, '2026-11-20T10:07:00Z')",
        a = delegate("ptask_a"),
        b = delegate("ptask_b"),
        c = delegate("ptask_c"),
    );
    run(db, &[
        "insert into projects (id, name, slug, stage, sort_order) values
           ('proj_plan', 'Planning', 'planning', 'build', 1),
           ('proj_sup', 'Portfolio', 'portfolio', 'launch', 2),
           ('proj_ok', 'Healthy one', 'healthy-one', 'build', 3)",
        "insert into project_tasks (id, project_id, title) values
           ('ptask_a', 'proj_plan', 'Ticket A'), ('ptask_b', 'proj_plan', 'Ticket B'), ('ptask_c', 'proj_plan', 'Ticket C')",
        "insert into workstreams (id, project_id, title, branch, status, project_task_id) values
           ('ws_b', 'proj_plan', 'B is running', 'b', 'running', 'ptask_b'),
           ('ws_s1', 'proj_sup', 'Blocked work', 's1', 'needs_action', null),
           ('ws_s2', 'proj_sup', 'Quiet work', 's2', 'queued', null),
           ('ws_ok', 'proj_ok', 'Fine work', 'ok', 'ready_for_review', null)",
        "insert into planning_conversations (id, project_id, title, kind, updated_at) values
           ('pconv_plan', 'proj_plan', 'Planning PM', 'pm', '2026-11-20T09:00:00Z'),
           ('pconv_brk', 'proj_plan', 'Returned breakout', 'breakout', '2026-11-20T09:00:00Z'),
           ('pconv_brk2', 'proj_plan', 'Closed breakout', 'breakout', '2026-11-20T09:00:00Z'),
           ('pconv_canvas', 'proj_plan', 'Design canvas', 'canvas', '2026-11-20T09:00:00Z'),
           ('pconv_mcp', 'proj_plan', 'External agents', 'mcp', '2026-11-20T09:00:00Z'),
           ('pconv_sup', 'proj_sup', 'Portfolio PM', 'pm', '2026-11-20T09:00:00Z'),
           ('pconv_ok', 'proj_ok', 'Healthy PM', 'pm', '2026-11-20T09:00:00Z')",
        "insert into planning_plans (project_id, body, revision, updated_at) values ('proj_plan', 'Ship the login fix.', 3, '2026-11-20T09:30:00Z')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, status, adapter, model, error, summary, created_at) values
           ('pturn_plan', 'planning', 'pconv_plan', 'pconv_plan', 'completed', 'codex', 'gpt-5', null, null, '2026-11-20T10:00:00Z'),
           ('pturn_canvas', 'canvas', 'pconv_canvas', 'pconv_canvas', 'running', 'claude', '', null, null, '2026-11-20T10:00:00Z'),
           ('pturn_sup', 'planning', 'pconv_sup', 'pconv_sup', 'completed', 'codex', '', null, 'The PM will handle it.', '2026-11-20T10:00:00Z'),
           ('pturn_sup2', 'planning', 'pconv_sup', 'pconv_sup', 'failed', 'codex', '', 'No harness', null, '2026-11-20T10:01:00Z')",
        "insert into project_notes (id, project_id, title, body, status) values
           ('pnote_one', 'proj_plan', 'Login loops', 'It loops.', 'shaping'),
           ('pnote_two', 'proj_plan', 'Logout', 'Add logout.', 'promoted')",
        "insert into project_note_tickets (id, project_id, note_id, task_id, created_at) values ('pntl_1', 'proj_plan', 'pnote_two', 'ptask_c', '2026-11-20T09:10:00Z')",
        "insert into note_refinement_sessions (id, project_id, conversation_id, status, created_at, updated_at) values
           ('nrs_open', 'proj_plan', 'pconv_plan', 'open', '2026-11-20T10:07:00Z', '2026-11-20T10:07:00Z'),
           ('nrs_done', 'proj_plan', 'pconv_plan', 'completed', '2026-11-20T09:20:00Z', '2026-11-20T09:25:00Z'),
           ('nrs_brk2', 'proj_plan', 'pconv_brk2', 'completed', '2026-11-20T09:20:00Z', '2026-11-20T09:25:00Z')",
        "insert into note_refinement_items (id, session_id, note_id, state, reason, created_at) values
           ('nri_1', 'nrs_open', 'pnote_one', 'proposed', '', '2026-11-20T10:07:00Z'),
           ('nri_2', 'nrs_done', 'pnote_two', 'promoted', 'Done', '2026-11-20T09:20:00Z'),
           ('nri_3', 'nrs_brk2', 'pnote_two', 'dismissed', 'Elsewhere', '2026-11-20T09:20:00Z')",
        r#"insert into note_refinement_revisions (id, session_id, action_id, kind, reason, fields, related_action_ids, created_at) values
           ('nrr_1', 'nrs_open', 'pact_refine', 'revised', 'Tighter scope', '["boundaries"]', '[]', '2026-11-20T10:08:00Z')"#,
        r#"insert into planning_breakouts (id, project_id, parent_conversation_id, conversation_id, title, problem, status, summary,
                                         note_ids, action_ids, created_at, updated_at, returned_at) values
           ('brk_ret', 'proj_plan', 'pconv_plan', 'pconv_brk', 'Returned breakout', 'Why the loop?', 'returned', 'It was the cookie.',
            '["pnote_one"]', '["pact_done"]', '2026-11-20T09:40:00Z', '2026-11-20T09:50:00Z', '2026-11-20T09:50:00Z'),
           ('brk_closed', 'proj_plan', 'pconv_plan', 'pconv_brk2', 'Closed breakout', 'Refine notes', 'open', null,
            '[]', '[]', '2026-11-20T09:41:00Z', '2026-11-20T09:45:00Z', null)"#,
        "insert into attention_items (id, workstream_id, dedupe_key, kind, title, action) values
           ('attn_1', 'ws_s1', 'attn_key_1', 'decision', 'Decide on S1', 'decide')",
        "insert into pm_reports (dedupe_key, project_id, conversation_id, workstream_id, source_seq, kind, disposition) values
           ('rep_blocked', 'proj_sup', 'pconv_sup', 'ws_s1', 1, 'blocked', 'decision_required'),
           ('rep_old', 'proj_sup', 'pconv_sup', 'ws_s1', 1, 'completed', 'informational'),
           ('rep_bad', 'proj_sup', 'pconv_sup', 'ws_s2', 1, 'completed', 'informational'),
           ('rep_ok', 'proj_ok', 'pconv_ok', 'ws_ok', 1, 'completed', 'informational')",
        r#"insert into project_initiatives (id, project_id, title, summary, owner, signed_off) values
           ('pinit_open', 'proj_sup', 'Self-serve checkout', 'A summary long enough to be cut at the portfolio limit, which is two hundred and eighty characters. It keeps going so that the Head of Product sees only the start of the outcome, and the PM keeps the whole text with every item, phase and piece of evidence behind it, as   the portfolio promises.', 'Sam', null),
           ('pinit_done', 'proj_sup', 'Old launch', '', '', '{"at":"2026-11-01T00:00:00.000Z","by":"local-user"}')"#,
    ])
    .await;
    run(db, &[actions.as_str()]).await;
    let recent = (chrono::Utc::now() - chrono::Duration::hours(1)).format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let rows = [
        event("planning", "pconv_plan", Some("pturn_plan"), "user.message", json!({ "text": "Plan the login work" }), 0),
        event("planning", "pconv_plan", Some("pturn_plan"), "agent.progress", json!({ "message": "Reading the board" }), 1),
        event("planning", "pconv_plan", Some("pturn_plan"), "tool.call", json!({ "name": "context", "args": { "query": "login" } }), 1),
        event("planning", "pconv_plan", Some("pturn_plan"), "agent.message", json!({ "text": "Draft answer" }), 1),
        event("planning", "pconv_plan", Some("pturn_plan"), "action.proposed", json!({ "actionId": "pact_a_old", "reason": "Start A" }), 1),
        event("planning", "pconv_plan", Some("pturn_plan"), "action.proposed", json!({ "actionId": "pact_create", "reason": "Add it" }), 5),
        event("planning", "pconv_plan", Some("pturn_plan"), "action.result", json!({ "actionId": "pact_done", "ok": true }), 6),
        event("planning", "pconv_plan", Some("pturn_plan"), "panel.focus", json!({ "panel": "decision", "actionId": "pact_create" }), 6),
        event("planning", "pconv_plan", Some("pturn_plan"), "config.requested", json!({ "request": { "id": "cfgr_1", "name": "STRIPE_KEY", "status": "pending" } }), 7),
        event("planning", "pconv_plan", None, "config.updated", json!({ "requestId": "cfgr_1", "status": "set", "scope": "project", "setBy": "local-user", "setAt": "2026-11-20T10:09:00.000Z" }), 9),
        event("planning", "pconv_plan", Some("pturn_plan"), "refinement.started", json!({ "sessionId": "nrs_open" }), 7),
        event("planning", "pconv_plan", None, "breakout.opened", json!({ "breakoutId": "brk_ret", "title": "Returned breakout" }), 8),
        event("planning", "pconv_plan", None, "breakout.opened", json!({ "breakoutId": "brk_closed", "title": "Closed breakout" }), 8),
        event("planning", "pconv_plan", None, "breakout.returned", json!({ "breakoutId": "brk_ret", "summary": "It was the cookie." }), 9),
        event("planning", "pconv_plan", None, "pm.report", report("rep_x", "completed", "ws_b", None, "2026-11-20T10:09:00.000Z", "B is done"), 9),
        event("planning", "pconv_plan", None, "agent.thread", json!({ "threadId": "athr_chat", "exchangeId": "aex_chat" }), 9),
        event("planning", "pconv_plan", None, "memory.created", json!({ "memory": { "id": "mem_1", "statement": "Use cookies." } }), 9),
        event("planning", "pconv_plan", None, "plan.updated", json!({ "summary": "Hidden", "revision": 3 }), 9),
        event("planning", "pconv_plan", Some("pturn_plan"), "agent.message", json!({ "text": "Here is the plan.", "final": true }), 10),
        event("breakout", "pconv_brk", None, "breakout.returned", json!({ "breakoutId": "brk_ret", "summary": "It was the cookie." }), 2),
        event("breakout", "pconv_brk", None, "user.message", json!({ "text": "Why the loop?", "from": { "kind": "agent", "role": "pm", "name": "Planning PM" } }), 1),
        event("canvas", "pconv_canvas", Some("pturn_canvas"), "user.message", json!({ "text": "Make the hero calmer" }), 1),
        event("canvas", "pconv_canvas", Some("pturn_canvas"), "tool.call", json!({ "name": "write", "args": { "path": "hero.html" } }), 2),
        event("planning", "pconv_mcp", None, "action.proposed", json!({ "actionId": "pact_c", "reason": "Start C" }), 4),
        event("planning", "pconv_sup", None, "pm.report", report("rep_old", "completed", "ws_s1", None, "2026-11-19T10:00:00.000Z", "S1 was fine"), 1),
        event("planning", "pconv_sup", None, "pm.report", report("rep_blocked", "blocked", "ws_s1", Some("attn_key_1"), "2026-11-20T10:00:00.000Z", "S1 is blocked"), 2),
        event("planning", "pconv_sup", None, "pm.report", json!({ "dedupeKey": "rep_bad", "kind": "completed" }), 3),
        event("planning", "pconv_ok", None, "pm.report", report("rep_ok", "completed", "ws_ok", None, &recent, "All good"), 4),
        event("supervisor", "head-of-product", None, "user.message", json!({ "text": "How are we doing?", "projectIds": ["proj_sup"] }), 1),
        event("supervisor", "head-of-product", None, "agent.progress", json!({ "message": "Reading reports" }), 2),
        event("supervisor", "head-of-product", None, "agent.message", json!({ "text": "Streaming", "final": false }), 2),
        event("supervisor", "head-of-product", None, "agent.message", json!({ "text": "", "final": true }), 2),
        event("supervisor", "head-of-product", None, "agent.message", json!({ "text": "Portfolio is mixed.", "final": true, "projectIds": ["proj_sup", "proj_ok"] }), 3),
        event("supervisor", "head-of-product", None, "user.message", json!({ "text": "Gone project", "projectIds": ["proj_gone"] }), 4),
        event("supervisor", "head-of-product", None, "user.message", json!({ "text": "A reminder", "origin": "system" }), 5),
        event("supervisor", "head-of-product", None, "agent.thread", json!({ "threadId": "athr_chat", "exchangeId": "aex_fail" }), 6),
        event("supervisor", "head-of-product", None, "supervisor.receipt", json!({ "requestKey": "r1", "result": {} }), 6),
        event("supervisor", "head-of-product", None, "supervisor.delegated", json!({ "projectId": "proj_sup", "conversationId": "pconv_sup", "turnId": "pturn_sup", "text": "Unblock S1", "sourceSeq": null }), 7),
        event("supervisor", "head-of-product", None, "supervisor.delegated", json!({ "projectId": "proj_sup", "conversationId": "pconv_sup", "turnId": "pturn_sup2", "text": "Try again", "sourceSeq": 2 }), 8),
        event("supervisor", "head-of-product", None, "supervisor.delegated", json!({ "projectId": "proj_sup", "conversationId": "pconv_sup", "text": "Not yet queued", "sourceSeq": null }), 9),
        event("supervisor", "voice", None, "user.message", json!({ "text": "Status, please", "origin": "user" }), 1),
        event("supervisor", "voice", None, "agent.message", json!({ "text": "All quiet.", "final": true }), 2),
    ];
    run(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
}

async fn planning_reads(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "chat_planning");
    let mut stream = open_stream(server).await;
    check.same("GET", "/api/chat/planning/pconv_plan", None).await;
    let announced = stream.after_write().await;
    check.observe("announced after the first read", None, (200, json!(announced)));
    for (step, sql) in [
        ("the actions after the first read", "select id, status, result from planning_actions order by id"),
        (
            "the superseded events",
            "select chat_surface, chat_id, turn_id, type, payload, actor_id from events where type = 'action.superseded' order by seq",
        ),
    ] {
        check.observe(step, None, (200, rows_json(db, sql).await));
    }
    let plan_message = seq_of(db, "pconv_plan", "agent.message", 10).await;
    let paths = [
        "/api/chat/planning/pconv_plan".to_string(),
        format!("/api/chat/planning/pconv_plan?before={plan_message}&limit=3"),
        "/api/chat/breakout/pconv_brk".to_string(),
        "/api/chat/breakout/pconv_brk2".to_string(),
        "/api/chat/canvas/pconv_canvas".to_string(),
        "/api/chat/planning/pconv_mcp".to_string(),
        "/api/chat/canvas/pconv_plan".to_string(),
        "/api/chat/planning/pconv_brk".to_string(),
        "/api/chat/planning/pconv_missing".to_string(),
        "/api/planning/conversations/pconv_plan".to_string(),
        format!("/api/planning/conversations/pconv_plan?before={plan_message}"),
        "/api/planning/conversations/pconv_brk".to_string(),
        "/api/planning/conversations/pconv_brk2".to_string(),
        "/api/planning/conversations/pconv_canvas".to_string(),
        "/api/planning/conversations/pconv_mcp".to_string(),
        "/api/planning/conversations/pconv_missing".to_string(),
        "/api/planning/conversations/pconv_plan?before=".to_string(),
        "/api/planning/conversations/pconv_plan?before=abc".to_string(),
        "/api/planning/conversations/pconv_plan?before=0".to_string(),
        "/api/planning/conversations/pconv_plan?before=1.5".to_string(),
        "/api/planning/conversations/pconv_plan?before=-3".to_string(),
    ];
    for path in paths {
        check.same("GET", &path, None).await;
    }
    let announced = stream.after_write().await;
    check.observe("announced after the later reads", None, (200, json!(announced)));
    check.finish()
}

async fn supervisor_reads(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "chat_supervisor");
    let reminder = seq_of(db, "head-of-product", "user.message", 5).await;
    let paths = [
        "/api/supervisor".to_string(),
        "/api/chat/supervisor/head-of-product".to_string(),
        "/api/chat/supervisor/head-of-product?limit=2".to_string(),
        format!("/api/chat/supervisor/head-of-product?before={reminder}"),
        "/api/chat/supervisor/voice".to_string(),
        "/api/chat/supervisor/nobody".to_string(),
    ];
    for path in paths {
        check.same("GET", &path, None).await;
    }
    check.finish()
}
