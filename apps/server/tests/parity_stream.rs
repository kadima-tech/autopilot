//! `/api/stream` under both values of `AUTOPILOT_STREAM`.
//!
//! The same writes are made against two fresh control planes, one whose
//! stream the TypeScript API serves and one whose stream this server serves,
//! and the ordered messages a client receives must be the same: the opening,
//! what each write publishes (TypeScript commands and routes, Rust commands,
//! chat rows, workstream events with their projection, note captures and
//! hints), a burst from both sides, and what a reconnecting client is
//! replayed. Generated ids and timestamps are masked.
//!
//! Needs the checkout's `node_modules` (`pnpm install`).

mod support;

use std::time::{Duration, Instant};

use autopilot_contracts::chat::ChatSurface;
use autopilot_server::domain::store::append_chat;
use autopilot_server::stream::publish_planning;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

use support::parity::{command, compare_transcripts, is_host_platform, mode, normalize, typescript_transcript, Mode};
use support::{start_with, Database, Server, Side, TOKEN};

/// How long a step's messages may keep arriving after the last one.
const QUIET: Duration = Duration::from_millis(1500);
const BURST: usize = 40;
const WORKSTREAMS: usize = 4;

/// One SSE frame: its id (`"seq"` when it is the message's own seq) and its message.
fn frame_value(id: Option<&str>, data: &str) -> Value {
    let message: Value = serde_json::from_str(data).unwrap_or_else(|_| Value::String(data.to_string()));
    let id = match id {
        Some(id) if message["seq"].as_i64().is_some_and(|seq| seq.to_string() == id) => json!("seq"),
        Some(id) => json!(id),
        None => Value::Null,
    };
    json!({ "id": id, "message": message })
}

/// Ids the shared masking does not know (`ncap_…`), the data directory and
/// the server's own platform are masked here.
fn masked(value: &Value, data_dir: &str) -> Value {
    match normalize(value, true) {
        Value::String(text) if text.starts_with("ncap_") => json!("<generated>"),
        Value::String(text) => json!(text.replace(data_dir, "<data>")),
        Value::Array(items) => Value::Array(items.iter().map(|item| masked(item, data_dir)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), if is_host_platform(&map, key) { json!("<host>") } else { masked(item, data_dir) }))
                .collect(),
        ),
        other => other,
    }
}

fn without_seqs(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter().map(|(key, item)| (key.clone(), if key == "seq" || key == "version" { Value::Null } else { without_seqs(item) })).collect(),
        ),
        other => other.clone(),
    }
}

/// Where two recordings first part, for a readable failure.
fn first_difference(expected: &Value, actual: &Value, path: String) -> Option<String> {
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            keys.into_iter().find_map(|key| first_difference(&a.get(key).cloned().unwrap_or(Value::Null), &b.get(key).cloned().unwrap_or(Value::Null), format!("{path}.{key}")))
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).enumerate().find_map(|(index, (a, b))| first_difference(a, b, format!("{path}[{index}]")))
        }
        _ if expected == actual => None,
        _ => Some(format!("{path}: typescript {} / rust {}", short(expected), short(actual))),
    }
}

fn short(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() > 600 { format!("{}…", text.chars().take(600).collect::<String>()) } else { text }
}

/// An open `/api/stream`: its response headers, and each frame (comments as `{ "comment": … }`) as it arrives.
struct Stream {
    headers: Value,
    frames: mpsc::UnboundedReceiver<Value>,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn open(server: &Server, query: &str, headers: &[(&str, &str)]) -> Stream {
    let mut request = server.http.get(format!("{}/api/stream{query}", server.base)).bearer_auth(TOKEN);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = request.send().await.expect("opening the stream");
    assert_eq!(response.status(), 200);
    let names = ["content-type", "cache-control", "x-accel-buffering"];
    let headers = Value::Object(
        names.iter().map(|name| (name.to_string(), json!(response.headers().get(*name).and_then(|value| value.to_str().ok())))).collect::<Map<_, _>>(),
    );
    let (sender, frames) = mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        let mut buffer = String::new();
        while let Ok(Some(chunk)) = response.chunk().await {
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buffer.find("\n\n") {
                let block: String = buffer.drain(..end + 2).collect();
                let (mut id, mut data, mut other) = (None, Vec::new(), Vec::new());
                for line in block.lines() {
                    match line.split_once(": ") {
                        Some(("id", value)) => id = Some(value.to_string()),
                        Some(("data", value)) => data.push(value.to_string()),
                        _ => other.push(line.to_string()),
                    }
                }
                let frame = if data.is_empty() { json!({ "comment": other.join("\n") }) } else { frame_value(id.as_deref(), &data.join("\n")) };
                if sender.send(frame).is_err() {
                    return;
                }
            }
        }
    });
    Stream { headers, frames, reader }
}

impl Stream {
    /// Frames until `done` holds for one, then until the stream is quiet.
    async fn until(&mut self, what: &str, mut done: impl FnMut(&Value) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut frames = Vec::new();
        let mut seen = false;
        loop {
            let wait = if seen { QUIET } else { deadline.saturating_duration_since(Instant::now()) };
            match tokio::time::timeout(wait, self.frames.recv()).await {
                Ok(Some(frame)) => {
                    seen |= done(&frame);
                    // Keepalives come on a timer, not from a write.
                    if frame.get("comment").and_then(Value::as_str) != Some(": ping") {
                        frames.push(frame);
                    }
                }
                Ok(None) => panic!("the stream closed while waiting for {what}"),
                Err(_) if seen => return frames,
                Err(_) => panic!("the stream never delivered {what}; it sent {frames:?}"),
            }
        }
    }
}

fn is_snapshot(frame: &Value) -> bool {
    frame["message"]["kind"] == "snapshot"
}

async fn seed(db: &sqlx::PgPool) {
    let mut statements = vec![
        "insert into projects (id, name, slug) values ('proj_stream', 'Stream', 'stream-parity')".to_string(),
        "insert into workstreams (id, project_id, title, branch) values ('ws_stream', 'proj_stream', 'Streamed work', 'streamed')".to_string(),
        "insert into planning_conversations (id, project_id, title) values ('pconv_stream', 'proj_stream', 'Stream talk')".to_string(),
        "insert into chat_turns (id, surface, chat_id, conversation_id, adapter) values ('pturn_stream', 'planning', 'pconv_stream', 'pconv_stream', 'scripted')".to_string(),
        "insert into memories (id, project_id, title, statement, tags, importance, source_session_surface, source_session_id, search_vector)
         values ('mem_stream', 'proj_stream', 'Retry limit', 'Retries are bounded at three attempts.', '[]', 3, 'planning', 'pturn_stream', null)"
            .to_string(),
        "insert into project_tasks (id, project_id, title) values ('ptask_stream', 'proj_stream', 'Stream feature')".to_string(),
        "insert into project_tasks (id, project_id, title, kind, design_for_task_id) values ('ptask_stream_d', 'proj_stream', 'Design: stream', 'design', 'ptask_stream')"
            .to_string(),
    ];
    for index in 0..WORKSTREAMS {
        statements.push(format!("insert into workstreams (id, project_id, title, branch) values ('ws_burst_{index}', 'proj_stream', 'Burst {index}', 'burst-{index}')"));
    }
    for statement in statements {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn ok(server: &Server, method: &str, path: &str, body: Option<Value>) {
    let (status, answer) = server.call(Side::Rust, method, path, body.as_ref()).await;
    assert!(status < 300, "{method} {path}: {status} {answer}");
}

/// Everything one control plane's stream sent, step by step.
async fn record(mode: &str) -> Option<Vec<(String, Value)>> {
    let database = Database::open().await?;
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_STREAM", mode)]).await;
    let db = database.pool().await;
    seed(&db).await;
    let mut steps: Vec<(String, Value)> = Vec::new();

    let mut stream = open(&server, "", &[]).await;
    steps.push(("headers".into(), stream.headers.clone()));
    let opening = stream.until("the snapshot", is_snapshot).await;
    steps.push(("opening".into(), json!(opening)));

    // A TypeScript route: a workstream event and its projection.
    ok(&server, "POST", "/api/workstreams/ws_stream/archive", None).await;
    let frames = stream.until("the archived workstream", |frame| frame["message"]["workstream"]["archived"] == true).await;
    steps.push(("typescript archive".into(), json!(frames)));

    // A Rust command: the same through `append_workstream`.
    ok(&server, "POST", "/api/commands", Some(command("workstream.unarchive", json!({ "workstreamId": "ws_stream" })))).await;
    let frames = stream.until("the restored workstream", |frame| frame["message"]["workstream"]["archived"] == false).await;
    steps.push(("rust unarchive".into(), json!(frames)));

    // A Rust chat row and the planning hint after it.
    ok(&server, "PATCH", "/api/projects/proj_stream/memories/mem_stream", Some(json!({ "expectedRevision": 1, "retire": false, "reason": "Stream" }))).await;
    let frames = stream.until("the planning hint", |frame| frame["message"]["kind"] == "planning").await;
    steps.push(("rust chat row".into(), json!(frames)));

    // A TypeScript command whose view is sent whole: the capture, then its routing.
    ok(&server, "POST", "/api/commands", Some(command("note.capture", json!({ "title": "Streamed", "body": "Something about the stream" })))).await;
    let frames = stream.until("the routed capture", |frame| frame["message"]["kind"] == "note-capture" && frame["message"]["capture"]["status"] != "pending").await;
    steps.push(("typescript capture".into(), json!(last_capture(frames))));

    // Rust hints.
    ok(&server, "POST", "/api/commands", Some(command("projectTask.skipDesign", json!({ "taskId": "ptask_stream", "reason": "Stream" })))).await;
    let frames = stream.until("the projects hint", |frame| frame["message"]["kind"] == "projects").await;
    steps.push(("rust hints".into(), json!(frames)));

    // A TypeScript hint.
    ok_any(&server, "/api/mcp-oauth/callback?state=nope").await;
    let frames = stream.until("the projects hint", |frame| frame["message"]["kind"] == "projects").await;
    steps.push(("typescript hint".into(), json!(frames)));

    // A burst from this server: rows and hints in one transaction keep their order.
    let mut tx = db.begin().await.unwrap();
    for index in 0..BURST {
        let payload = json!({ "kind": "corrected", "reason": format!("burst {index}") });
        append_chat(&mut tx, ChatSurface::Planning, "pconv_stream", None, "memory.corrected", payload.as_object().unwrap(), "local-user").await.unwrap();
        publish_planning(&mut tx, "proj_stream", &format!("burst {index}")).await.unwrap();
    }
    tx.commit().await.unwrap();
    let frames = stream.until("the burst's last hint", |frame| frame["message"]["conversationId"] == format!("burst {}", BURST - 1)).await;
    let kinds: Vec<_> = frames.iter().map(|frame| frame["message"]["kind"].as_str().unwrap_or_default().to_string()).collect();
    assert_eq!(kinds, (0..BURST).flat_map(|_| ["chat", "planning"]).collect::<Vec<_>>(), "{mode}: a hint overtook its row");
    let seqs: Vec<i64> = frames.iter().filter_map(|frame| frame["message"]["seq"].as_i64()).collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{mode}: rows out of order: {seqs:?}");
    steps.push(("rust burst".into(), json!(frames)));

    // A burst from the TypeScript API: concurrent archives; each row comes before its workstream's view.
    let archives = (0..WORKSTREAMS).map(|index| {
        let server = &server;
        async move { ok(server, "POST", &format!("/api/workstreams/ws_burst_{index}/archive"), None).await }
    });
    futures_util::future::join_all(archives).await;
    let mut archived = std::collections::HashSet::new();
    let frames = stream
        .until("every archived workstream", |frame| {
            if frame["message"]["workstream"]["archived"] == true {
                archived.insert(frame["message"]["workstream"]["id"].to_string());
            }
            archived.len() == WORKSTREAMS
        })
        .await;
    for index in 0..WORKSTREAMS {
        let id = format!("ws_burst_{index}");
        let row = frames.iter().position(|frame| frame["message"]["event"]["workstreamId"] == id.as_str()).unwrap_or_else(|| panic!("{mode}: no row for {id}"));
        let view = frames.iter().position(|frame| frame["message"]["workstream"]["id"] == id.as_str()).unwrap();
        assert!(row < view, "{mode}: {id}'s view overtook its row");
    }
    // Concurrent transactions commit in any order, so their seqs differ between
    // runs: what each sent is compared, not how they interleave.
    let mut sorted: Vec<Value> = frames.iter().map(without_seqs).collect();
    sorted.sort_by_key(|frame| {
        let message = &frame["message"];
        let id = message["event"]["workstreamId"].as_str().or(message["workstream"]["id"].as_str()).unwrap_or_default().to_string();
        (id, message["kind"] != "event")
    });
    steps.push(("typescript burst".into(), json!(sorted)));

    // Sequential writes again, so a reconnect has known rows to resume after.
    let mut frames = Vec::new();
    for index in 0..WORKSTREAMS {
        ok(&server, "POST", "/api/commands", Some(command("workstream.unarchive", json!({ "workstreamId": format!("ws_burst_{index}") })))).await;
        frames.extend(stream.until("the restored workstream", |frame| frame["message"]["workstream"]["id"] == format!("ws_burst_{index}").as_str()).await);
    }
    let last = frames.iter().rev().find_map(|frame| frame["message"]["seq"].as_i64()).expect("a stored row");
    // A row stored in the background (a PM report) shifts every later seq and may interleave.
    let restored: Vec<Value> = frames
        .iter()
        .filter(|frame| {
            let message = &frame["message"];
            let id = message["event"]["workstreamId"].as_str().or(message["workstream"]["id"].as_str()).unwrap_or_default();
            id.starts_with("ws_burst_")
        })
        .map(without_seqs)
        .collect();
    steps.push(("rust unarchives".into(), json!(restored)));
    drop(stream);

    // Reconnecting: from `Last-Event-ID`, `?cursor=` (the later wins), and a cursor that is no number.
    let middle = last - 3;
    for (name, query, headers) in [
        ("last-event-id", String::new(), vec![("last-event-id", middle.to_string())]),
        ("cursor", format!("?cursor={middle}"), vec![]),
        ("the later of both", format!("?cursor={}", middle - 5), vec![("last-event-id", middle.to_string())]),
        ("a cursor past the end", format!("?cursor={}", last + 100), vec![]),
    ] {
        let headers: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
        let mut resumed = open(&server, &query, &headers).await;
        let frames = resumed.until("the snapshot", is_snapshot).await;
        steps.push((format!("reconnect with {name}"), json!(frames)));
    }
    // Its replay query fails, so neither replay nor snapshot is sent; live messages still are.
    let mut fractional = open(&server, "?cursor=1.5", &[]).await;
    let mut frames = fractional.until("the retry", |frame| frame.get("comment").is_some()).await;
    ok_any(&server, "/api/mcp-oauth/callback?state=nope").await;
    frames.extend(fractional.until("the projects hint", |frame| frame["message"]["kind"] == "projects").await);
    steps.push(("reconnect with a cursor that is no whole number".into(), json!(frames)));
    drop(fractional);
    let mut fresh = open(&server, "?cursor=nonsense", &[]).await;
    let frames = fresh.until("the snapshot", is_snapshot).await;
    let replayed = frames.iter().filter(|frame| frame["id"] == "seq").count();
    steps.push(("reconnect with a cursor that is no number".into(), json!({ "replayed": replayed, "last": frames.last() })));

    drop(fresh);
    drop(server);
    let data_dir = database.data_dir().display().to_string();
    db.close().await;
    database.close().await;
    Some(steps.into_iter().map(|(step, value)| (step, masked(&value, &data_dir))).collect())
}

/// Each capture change is announced as a pointer that the bridge republishes
/// with the row as it is when read, so how many intermediate snapshots (a
/// `pending` before the `filed`) arrive depends on timing. Keep the last
/// capture frame and everything else in order.
fn last_capture(frames: Vec<Value>) -> Vec<Value> {
    let is_capture = |frame: &Value| frame["message"]["kind"] == "note-capture";
    let last = frames.iter().rposition(is_capture);
    frames.into_iter().enumerate().filter(|(index, frame)| !is_capture(frame) || Some(*index) == last).map(|(_, frame)| frame).collect()
}

/// A GET whose answer does not matter, only what it publishes.
async fn ok_any(server: &Server, path: &str) {
    server.http.get(format!("{}{path}", server.base)).send().await.expect("request");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stream_is_the_same_from_either_side() {
    if Database::open().await.is_none() {
        return;
    }
    let as_steps = |steps: Vec<(String, Value)>| steps.into_iter().map(|(step, frames)| json!({ "step": step, "frames": frames })).collect::<Vec<_>>();
    let typescript = typescript_transcript("stream", || async { as_steps(record("typescript").await.expect("the database opened")) }).await;
    let rust = as_steps(record("rust").await.expect("the database opened"));
    if mode("live/stream") == Mode::Record(Side::Rust) {
        return compare_transcripts("stream", &typescript, &[("rust", rust)]);
    }
    let mut failures = Vec::new();
    for (expected, actual) in typescript.iter().zip(&rust) {
        if expected != actual {
            let difference = first_difference(&expected["frames"], &actual["frames"], String::new());
            failures.push(format!("{}: {}", expected["step"].as_str().unwrap_or_default(), difference.unwrap_or_else(|| "arrays of different lengths".into())));
        }
    }
    assert_eq!(typescript.len(), rust.len());
    assert!(failures.is_empty(), "{} difference(s):\n{}", failures.len(), failures.join("\n"));
}
