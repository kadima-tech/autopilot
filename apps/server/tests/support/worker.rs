//! A scripted worker on `/api/worker`, for the tests that hold the hub to
//! the frames the TypeScript hub sent.

#![allow(dead_code)]

use std::time::Duration;

use autopilot_contracts::runtime_identity::runtime_fingerprint;
use autopilot_server::ws::{self, Message, Socket};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::parity::{is_host_platform, normalize};
use super::{repo_root, Server, TOKEN};

pub const RUNTIME: &str = "rt_parity";
pub const KEY: &str = "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
/// Frames that arrive after the one a step waits for still belong to it.
pub const SETTLE: Duration = Duration::from_millis(400);

pub struct Worker {
    pub runtime: &'static str,
    pub key: &'static str,
    pub capabilities: Value,
    /// Dropped once the server closed it, as a worker drops its connection.
    pub socket: Option<Socket>,
    /// What a step received, in order.
    pub received: Vec<Value>,
    pub closed: Option<(u16, String)>,
}

impl Worker {
    pub async fn connect(server: &Server) -> Worker {
        Worker::connect_as(server, RUNTIME, KEY, json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"] })).await
    }

    pub async fn connect_as(server: &Server, runtime: &'static str, key: &'static str, capabilities: Value) -> Worker {
        let authority = server.base.trim_start_matches("http://");
        let socket = ws::connect(authority, "/api/worker", &[]).await.expect("connecting to /api/worker");
        Worker { runtime, key, capabilities, socket: Some(socket), received: Vec::new(), closed: None }
    }

    pub async fn send(&mut self, message: Value) {
        self.socket.as_mut().expect("an open socket").send(Message::text(message.to_string())).await.unwrap();
    }

    pub async fn hello(&mut self, incarnation: &str) {
        self.hello_running(incarnation, None).await;
    }

    /// A hello that names the runs the worker is still executing.
    pub async fn hello_running(&mut self, incarnation: &str, active_runs: Option<&[&str]>) {
        self.hello_listing(incarnation, active_runs, None).await;
    }

    /// A hello that names the runs and the leases the worker is still executing.
    pub async fn hello_listing(&mut self, incarnation: &str, active_runs: Option<&[&str]>, active_leases: Option<&[&str]>) {
        let mut hello = json!({
            "type": "hello", "runtimeId": self.runtime, "token": TOKEN, "name": "Parity worker",
            "host": "parity-host", "os": "linux", "arch": "x64", "incarnation": incarnation,
            "publicKey": self.key, "fingerprint": runtime_fingerprint(self.key).unwrap(), "machineId": "machine-parity",
            "capabilities": self.capabilities,
        });
        if let Some(runs) = active_runs {
            hello["activeRuns"] = json!(runs);
        }
        if let Some(leases) = active_leases {
            hello["activeLeases"] = json!(leases);
        }
        self.send(hello).await;
    }

    /// Read (and so answer pings) for a while.
    pub async fn listen(&mut self, duration: Duration) {
        let socket = self.socket.as_mut().expect("an open socket");
        while let Ok(Some(Ok(message))) = tokio::time::timeout(duration, socket.next()).await {
            if let Message::Text(text) = message {
                self.received.push(serde_json::from_str(text.as_str()).unwrap());
            }
        }
    }

    /// Read until a frame of `kind` arrives (and `SETTLE` after it); `None` waits for the socket to close.
    pub async fn until(&mut self, kind: Option<&str>) -> Value {
        let mut found = Value::Null;
        let mut deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let next = tokio::time::timeout_at(deadline, self.socket.as_mut().expect("an open socket").next()).await;
            let Ok(next) = next else {
                assert!(!found.is_null() || kind.is_none() && self.closed.is_some(), "timed out waiting for {kind:?}; got {:?}", self.received);
                return found;
            };
            match next {
                Some(Ok(Message::Text(text))) => {
                    let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                    if found.is_null() && kind.is_some_and(|kind| frame["type"] == kind) {
                        found = frame.clone();
                        deadline = tokio::time::Instant::now() + SETTLE;
                    }
                    self.received.push(frame);
                }
                Some(Ok(Message::Close(frame))) => {
                    self.closed = frame.map(|frame| (u16::from(frame.code), frame.reason.to_string()));
                }
                Some(Ok(_)) => {}
                None | Some(Err(_)) => {
                    assert!(kind.is_none(), "the socket closed while waiting for {kind:?}");
                    self.socket = None;
                    return found;
                }
            }
        }
    }
}

/// Enrol, approve and answer the workspace probe, so the worker takes leases on the shared disk.
pub async fn admit(server: &Server, worker: &mut Worker) {
    worker.hello("inc_dispatch").await;
    let ok = worker.until(Some("hello.ok")).await;
    let (status, answer) = server.call("POST", &format!("/api/runtimes/{}/approve", worker.runtime), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("plugins.update")).await;
    answer_probe(worker, &ok).await;
    worker.listen(SETTLE).await;
    worker.received.clear();
}

/// Answer the workspace probe of a `hello.ok`, so the worker takes leases on the shared disk.
pub async fn answer_probe(worker: &mut Worker, ok: &Value) {
    let install_id = std::fs::read_to_string(ok["workspaceProbe"].as_str().expect("a workspace probe path")).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;
}

/// A queued scripted run `id` in its own workstream of project `proj_parity`.
pub async fn queue_run(db: &PgPool, id: &str) {
    for statement in [
        format!("insert into workstreams (id, project_id, title, branch) values ('ws_{id}', 'proj_parity', '{id}', '{id}')"),
        format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
        format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'queued')"),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
}

pub async fn wait_for(db: &PgPool, sql: &str) {
    for _ in 0..200 {
        if sqlx::query_scalar::<_, bool>(sql).fetch_one(db).await.unwrap() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {sql}");
}

/// Values that differ between two runs by design: lease ids and tokens,
/// whatever names the server's port, its data directory or this checkout, and
/// the platform of the machine the server runs on (its own `rt_local`).
pub fn mask(value: &Value, base: &str, data_dir: &str) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let lower = key.to_ascii_lowercase();
                    let generated = key == "leaseId" || key == "id" && value.as_str().is_some_and(|id| id.starts_with("lease_"))
                        || lower.ends_with("token") && value.is_string();
                    let masked = if generated {
                        json!("<generated>")
                    } else if is_host_platform(map, key) {
                        json!("<host>")
                    } else {
                        mask(value, base, data_dir)
                    };
                    (key.clone(), masked)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|item| mask(item, base, data_dir)).collect()),
        Value::String(text) => {
            let text = text.replace(base, "<server>").replace(data_dir, "<data>").replace(&repo_root().display().to_string(), "<repo>");
            json!(wall_clock(&text))
        }
        other => other.clone(),
    }
}

/// A pause's wording names the minute it continues at, which moves with the clock.
fn wall_clock(text: &str) -> String {
    static MINUTE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC").unwrap());
    MINUTE.replace_all(text, "<minute> UTC").into_owned()
}

pub struct Transcript {
    pub base: String,
    pub data_dir: String,
    pub steps: Vec<Value>,
}

impl Transcript {
    pub fn step(&mut self, name: &str, worker: &mut Worker, rows: Value) {
        let received: Vec<Value> = worker.received.drain(..).map(|frame| normalize(&mask(&frame, &self.base, &self.data_dir), true)).collect();
        let rows = normalize(&mask(&rows, &self.base, &self.data_dir), true);
        self.steps.push(json!({ "step": name, "received": received, "rows": rows }));
    }
}

pub fn fence(lease: &Value) -> Value {
    json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": "workstream" })
}

pub fn with(base: &Value, extra: Value) -> Value {
    let mut merged = base.clone();
    merged.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    merged
}

