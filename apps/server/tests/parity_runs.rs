//! The worker hub answers a worker the same whichever side holds its socket
//! (`AUTOPILOT_WORKER_HUB`, "The worker hub" in `docs/server.md`): one
//! scripted worker goes through enrolment, approval, a leased run, renewal, a
//! stale and a forged fence, an expired lease and its re-grant, a cancelled
//! run, a vault push, a restart that rebuilds its lease and removal against
//! each hub on a fresh database, and the frames it receives and the rows left
//! behind must match.

mod support;

use std::time::Duration;

use autopilot_contracts::runtime_identity::runtime_fingerprint;
use autopilot_server::ws::{self, Message, Socket};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, normalize, rows_json};
use support::{start_with, Database, Server, Side, TOKEN};

const RUNTIME: &str = "rt_parity";
const KEY: &str = "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
/// Frames that arrive after the one a step waits for still belong to it.
const SETTLE: Duration = Duration::from_millis(400);

/// Values that differ between two runs by design: lease ids and tokens, and
/// whatever names the server's port or data directory.
fn mask(value: &Value, base: &str, data_dir: &str) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let lower = key.to_ascii_lowercase();
                    let generated = key == "leaseId" || key == "id" && value.as_str().is_some_and(|id| id.starts_with("lease_"))
                        || lower.ends_with("token") && value.is_string();
                    (key.clone(), if generated { json!("<generated>") } else { mask(value, base, data_dir) })
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|item| mask(item, base, data_dir)).collect()),
        Value::String(text) => json!(text.replace(base, "<server>").replace(data_dir, "<data>")),
        other => other.clone(),
    }
}

struct Worker {
    runtime: &'static str,
    key: &'static str,
    capabilities: Value,
    /// Dropped once the server closed it, as a worker drops its connection.
    socket: Option<Socket>,
    /// What a step received, in order.
    received: Vec<Value>,
    closed: Option<(u16, String)>,
}

impl Worker {
    async fn connect(server: &Server) -> Worker {
        Worker::connect_as(server, RUNTIME, KEY, json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"] })).await
    }

    async fn connect_as(server: &Server, runtime: &'static str, key: &'static str, capabilities: Value) -> Worker {
        let authority = server.base.trim_start_matches("http://");
        let socket = ws::connect(authority, "/api/worker", &[]).await.expect("connecting to /api/worker");
        Worker { runtime, key, capabilities, socket: Some(socket), received: Vec::new(), closed: None }
    }

    async fn send(&mut self, message: Value) {
        self.socket.as_mut().expect("an open socket").send(Message::text(message.to_string())).await.unwrap();
    }

    async fn hello(&mut self, incarnation: &str) {
        self.hello_running(incarnation, None).await;
    }

    /// A hello that names the runs the worker is still executing.
    async fn hello_running(&mut self, incarnation: &str, active_runs: Option<&[&str]>) {
        let mut hello = json!({
            "type": "hello", "runtimeId": self.runtime, "token": TOKEN, "name": "Parity worker",
            "host": "parity-host", "os": "linux", "arch": "x64", "incarnation": incarnation,
            "publicKey": self.key, "fingerprint": runtime_fingerprint(self.key).unwrap(), "machineId": "machine-parity",
            "capabilities": self.capabilities,
        });
        if let Some(runs) = active_runs {
            hello["activeRuns"] = json!(runs);
        }
        self.send(hello).await;
    }

    /// Read (and so answer pings) for a while.
    async fn listen(&mut self, duration: Duration) {
        let socket = self.socket.as_mut().expect("an open socket");
        while let Ok(Some(Ok(message))) = tokio::time::timeout(duration, socket.next()).await {
            if let Message::Text(text) = message {
                self.received.push(serde_json::from_str(text.as_str()).unwrap());
            }
        }
    }

    /// Read until a frame of `kind` arrives (and `SETTLE` after it); `None` waits for the socket to close.
    async fn until(&mut self, kind: Option<&str>) -> Value {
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

struct Transcript {
    base: String,
    data_dir: String,
    steps: Vec<Value>,
}

impl Transcript {
    fn step(&mut self, name: &str, worker: &mut Worker, rows: Value) {
        let received: Vec<Value> = worker.received.drain(..).map(|frame| normalize(&mask(&frame, &self.base, &self.data_dir), true)).collect();
        let rows = normalize(&mask(&rows, &self.base, &self.data_dir), true);
        self.steps.push(json!({ "step": name, "received": received, "rows": rows }));
    }
}

async fn runtime_row(db: &PgPool) -> Value {
    rows_json(
        db,
        "select id, name, host, os, arch, status, approval_state, fingerprint, public_key, legacy_unclaimed, machine_id, capabilities, max_concurrent
           from runtimes",
    )
    .await
}

async fn run_rows(db: &PgPool, run: &str) -> Value {
    json!({
        "run": rows_json(db, &format!("select id, status, runtime_id, error, summary, attempt from runs where id = '{run}'")).await,
        "leases": rows_json(
            db,
            &format!(
                "select run_id, runtime_id, epoch, status, status <> 'active' or expires_at > now() + interval '30 seconds' as fresh
                   from leases where run_id = '{run}' order by created_at"
            ),
        )
        .await,
        "checkpoint": rows_json(db, &format!("select interruptions, recoveries, safe_point, parked_reason from run_checkpoints where run_id = '{run}'")).await,
        "events": rows_json(db, &format!("select type, actor_id, payload from events where run_id = '{run}' order by seq")).await,
    })
}

async fn queue_run(db: &PgPool, id: &str) {
    for statement in [
        format!("insert into workstreams (id, project_id, title, branch) values ('ws_{id}', 'proj_parity', '{id}', '{id}')"),
        format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
        format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'queued')"),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
}

async fn wait_for(db: &PgPool, sql: &str) {
    for _ in 0..200 {
        if sqlx::query_scalar::<_, bool>(sql).fetch_one(db).await.unwrap() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {sql}");
}

fn fence(lease: &Value) -> Value {
    json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": "workstream" })
}

fn with(base: &Value, extra: Value) -> Value {
    let mut merged = base.clone();
    merged.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    merged
}

/// One worker's whole life against one hub.
async fn transcript(hub: &str) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let mut server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").execute(&db).await.unwrap();
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };

    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    worker.until(Some("hello.ok")).await;
    t.step("enrolled pending", &mut worker, runtime_row(&db).await);

    let (status, answer) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{RUNTIME}/approve"), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("plugins.update")).await;
    t.step("approved", &mut worker, runtime_row(&db).await);

    worker.hello("inc_parity").await;
    let ok = worker.until(Some("hello.ok")).await;
    let probe = ok["workspaceProbe"].as_str().expect("a workspace probe path");
    let install_id = std::fs::read_to_string(probe).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;
    t.step("re-registered", &mut worker, runtime_row(&db).await);

    let mut second = Worker::connect(&server).await;
    second.hello("inc_second").await;
    tokio::join!(worker.listen(Duration::from_secs(5)), second.until(None));
    let closed = second.closed.clone().map(|(code, reason)| json!({ "code": code, "reason": reason }));
    t.step("a second process is refused", &mut second, json!({ "close": closed, "runtime": runtime_row(&db).await }));
    t.step("the first process keeps its connection", &mut worker, Value::Null);

    queue_run(&db, "run_done").await;
    let lease = worker.until(Some("lease")).await;
    t.step("leased", &mut worker, run_rows(&db, "run_done").await);
    let fenced = fence(&lease);
    worker.send(with(&fenced, json!({ "type": "heartbeat" }))).await;
    worker.send(with(&fenced, json!({ "type": "event", "event": { "type": "run.progress", "payload": { "message": "working" } } }))).await;
    worker.send(with(&fenced, json!({ "type": "event", "event": { "type": "run.progress", "payload": { "message": "zombie" } }, "epoch": 0 }))).await;
    worker.until(Some("error")).await;
    worker.send(with(&fenced, json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status in ('completed','failed') from runs where id = 'run_done'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("completed", &mut worker, run_rows(&db, "run_done").await);

    queue_run(&db, "run_stop").await;
    let lease = worker.until(Some("lease")).await;
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&command("run.cancel", json!({ "runId": "run_stop" })))).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("cancel")).await;
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "cancelled" }))).await;
    wait_for(&db, "select status = 'cancelled' from runs where id = 'run_stop'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("cancelled", &mut worker, run_rows(&db, "run_stop").await);

    queue_run(&db, "run_lapse").await;
    let lease = worker.until(Some("lease")).await;
    sqlx::query("update leases set expires_at = now() + interval '5 seconds' where run_id = 'run_lapse'").execute(&db).await.unwrap();
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat" }))).await;
    wait_for(&db, "select expires_at > now() + interval '30 seconds' from leases where run_id = 'run_lapse'").await;
    t.step("a heartbeat renews the lease", &mut worker, run_rows(&db, "run_lapse").await);
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat", "leaseId": "lease_forged" }))).await;
    worker.until(Some("error")).await;
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat", "runId": "run_other" }))).await;
    worker.until(Some("error")).await;
    t.step("a forged fence is refused", &mut worker, run_rows(&db, "run_lapse").await);

    sqlx::query("update leases set expires_at = now() - interval '1 second' where run_id = 'run_lapse'").execute(&db).await.unwrap();
    let regranted = worker.until(Some("lease")).await;
    assert_eq!(regranted["epoch"], 2, "{regranted}");
    t.step("an expired lease is interrupted and granted again", &mut worker, run_rows(&db, "run_lapse").await);
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "late" }))).await;
    worker.until(Some("error")).await;
    t.step("the expired lease writes nothing", &mut worker, run_rows(&db, "run_lapse").await);
    worker.send(with(&fence(&regranted), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status = 'completed' from runs where id = 'run_lapse'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("the new lease completes", &mut worker, run_rows(&db, "run_lapse").await);

    queue_run(&db, "run_restart").await;
    let lease = worker.until(Some("lease")).await;
    t.step("leased before a restart", &mut worker, run_rows(&db, "run_restart").await);
    drop(server);
    worker.until(None).await;
    worker.received.clear();
    server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    t.base = server.base.clone();
    t.step("the restart is recorded and the lease kept", &mut worker, run_rows(&db, "run_restart").await);
    let mut worker = Worker::connect(&server).await;
    worker.hello_running("inc_parity", Some(&["run_restart"])).await;
    worker.until(Some("hello.ok")).await;
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat" }))).await;
    wait_for(&db, "select exists (select 1 from events where run_id = 'run_restart' and type = 'run.resumed')").await;
    tokio::time::sleep(SETTLE).await;
    t.step("the same worker adopts it after the restart", &mut worker, run_rows(&db, "run_restart").await);
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status = 'completed' from runs where id = 'run_restart'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("and completes it", &mut worker, run_rows(&db, "run_restart").await);

    let wrap = json!({ "v": 1, "alg": "hkdf-sha256+xchacha20poly1305-ietf", "salt": "c2FsdA", "nonce": "bm9uY2U", "ciphertext": "Y2lwaGVy" });
    sqlx::query("insert into credential_vaults (id, recovery_wrap) values ('vault_install', $1)").bind(&wrap).execute(&db).await.unwrap();
    let ciphertext = json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "ciphertext": "Y2lwaGVy" });
    let body = json!({ "harnessId": "codex", "accountId": "acct_parity", "ciphertext": ciphertext });
    let (status, answer) = server.call(Side::Rust, "POST", "/api/broker/accounts", Some(&body)).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("vault.update")).await;
    t.step("vault pushed", &mut worker, Value::Null);

    let (status, answer) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{RUNTIME}/remove"), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(None).await;
    wait_for(&db, "select status = 'offline' from runtimes where id = 'rt_parity'").await;
    let closed = worker.closed.clone().map(|(code, reason)| json!({ "code": code, "reason": reason }));
    t.step("removed", &mut worker, json!({ "close": closed, "runtime": runtime_row(&db).await }));

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_sees_the_same_hub_whichever_side_holds_its_socket() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = transcript("typescript").await;
    let rust = transcript("rust").await;
    for (expected, actual) in typescript.iter().zip(&rust) {
        assert_eq!(
            expected,
            actual,
            "step {} differs\n typescript: {}\n rust:       {}",
            expected["step"],
            serde_json::to_string_pretty(expected).unwrap(),
            serde_json::to_string_pretty(actual).unwrap()
        );
    }
    assert_eq!(typescript.len(), rust.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_typescript_api_closes_the_workers_and_admits_them_again() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_WORKER_HUB", "rust")]).await;
    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    worker.until(Some("hello.ok")).await;

    let children = std::process::Command::new("pgrep").args(["-P", &server.pid().to_string()]).output().unwrap();
    for pid in String::from_utf8_lossy(&children.stdout).split_whitespace() {
        // SAFETY: plain signal delivery to the server's TypeScript child.
        unsafe { libc::kill(pid.parse().unwrap(), libc::SIGTERM) };
    }
    worker.until(None).await;
    assert_eq!(worker.closed, Some((1012, "control plane restarting".to_string())));

    // The server restarts the API; a hello sent meanwhile waits for the link.
    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    let ok = worker.until(Some("hello.ok")).await;
    assert_eq!(ok["approval"]["state"], "pending");

    drop(server);
    database.close().await;
}

/// A completion (fenced here, ended by the TypeScript hub) races this
/// server's expiry for leases about to run out: whichever statement takes the
/// row first wins, and the run is either completed or interrupted, never both.
#[tokio::test(flavor = "multi_thread")]
async fn a_completion_racing_an_expiry_ends_the_lease_once() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_WORKER_HUB", "rust")]).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").execute(&db).await.unwrap();
    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    worker.until(Some("hello.ok")).await;
    let (status, answer) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{RUNTIME}/approve"), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.hello("inc_parity").await;
    let ok = worker.until(Some("hello.ok")).await;
    let install_id = std::fs::read_to_string(ok["workspaceProbe"].as_str().unwrap()).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;

    let mut expired = 0;
    for round in 0..6u64 {
        let run = format!("run_race_{round}");
        queue_run(&db, &run).await;
        let lease = worker.until(Some("lease")).await;
        worker.received.clear();
        let lapses = format!("update leases set expires_at = now() + interval '{} milliseconds' where run_id = $1", round * 120);
        sqlx::query(&lapses).bind(&run).execute(&db).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "raced" }))).await;
        let ended = format!(
            "select r.status = 'completed' or exists (select 1 from events e where e.run_id = r.id and e.type = 'run.interrupted') from runs r where r.id = '{run}'"
        );
        wait_for(&db, &ended).await;
        worker.listen(SETTLE).await;
        let first: String = sqlx::query_scalar("select status from leases where run_id = $1 and epoch = 1").bind(&run).fetch_one(&db).await.unwrap();
        let event = |kind: &'static str| {
            sqlx::query_scalar::<_, bool>("select exists (select 1 from events where run_id = $1 and type = $2)").bind(run.clone()).bind(kind)
        };
        let interrupted = event("run.interrupted").fetch_one(&db).await.unwrap();
        let completed = event("run.completed").fetch_one(&db).await.unwrap();
        let refused = worker.received.iter().any(|frame| frame["type"] == "error");
        if interrupted {
            assert_eq!((first.as_str(), completed, refused), ("expired", false, true), "{run}: the expiry won, so the completion writes nothing");
            let granted = worker.received.iter().find(|frame| frame["type"] == "lease").cloned();
            let regranted = match granted {
                Some(lease) => lease,
                None => worker.until(Some("lease")).await,
            };
            worker.send(with(&fence(&regranted), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
            wait_for(&db, &format!("select status = 'completed' from runs where id = '{run}'")).await;
            expired += 1;
        } else {
            assert_eq!((first.as_str(), completed, refused), ("completed", true, false), "{run}: the completion won, so nothing expires it");
        }
    }
    eprintln!("the expiry won {expired} of 6 races");

    drop(server);
    db.close().await;
    database.close().await;
}

const RUNTIME_A: &str = "rt_dispatch_a";
const RUNTIME_B: &str = "rt_dispatch_b";
const KEY_B: &str = "x25519:ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8";

/// Enrol, approve and probe one worker, so it takes leases.
async fn admit(server: &Server, worker: &mut Worker) {
    worker.hello("inc_dispatch").await;
    let ok = worker.until(Some("hello.ok")).await;
    let (status, answer) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{}/approve", worker.runtime), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("plugins.update")).await;
    let install_id = std::fs::read_to_string(ok["workspaceProbe"].as_str().expect("a workspace probe path")).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;
    worker.listen(SETTLE).await;
    worker.received.clear();
}

/// Queue runs in one transaction, oldest first: `(id, adapter, the runtime holding its unpushed commits)`.
async fn queue_runs(db: &PgPool, runs: &[(&str, &str, Option<&str>)]) {
    let mut tx = db.begin().await.unwrap();
    for (index, (id, adapter, unpushed)) in runs.iter().enumerate() {
        sqlx::query("insert into workstreams (id, project_id, title, branch, unpushed_runtime_id) values ($1, 'proj_parity', $2, $2, $3)")
            .bind(format!("ws_{id}"))
            .bind(id)
            .bind(unpushed)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')")
            .bind(format!("task_{id}"))
            .bind(format!("ws_{id}"))
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "insert into runs (id, task_id, workstream_id, adapter, status, created_at)
             values ($1, $2, $3, $4, 'queued', now() + make_interval(secs => $5))",
        )
        .bind(id)
        .bind(format!("task_{id}"))
        .bind(format!("ws_{id}"))
        .bind(adapter)
        .bind(index as f64 / 1000.0)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// Read until `count` leases arrived (and `SETTLE` after the last).
async fn leases(worker: &mut Worker, count: usize) -> Vec<Value> {
    while worker.received.iter().filter(|frame| frame["type"] == "lease").count() < count {
        worker.until(Some("lease")).await;
    }
    worker.received.iter().filter(|frame| frame["type"] == "lease").cloned().collect()
}

async fn dispatch_rows(db: &PgPool) -> Value {
    json!({
        "runs": rows_json(db, "select id, status, runtime_id, waiting from runs order by id").await,
        "leases": rows_json(db, "select run_id, runtime_id, epoch, status from leases order by run_id, epoch").await,
        "turns": rows_json(db, "select id, surface, status, runtime_id, error from chat_turns order by id").await,
    })
}

/// Two workers with different capacities against one hub: who gets which
/// turn, in what order, what a full computer and a refused grant leave
/// queued, and what a completion frees.
async fn dispatch_transcript(hub: &str) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").execute(&db).await.unwrap();
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };

    let capabilities = |max: u32, adapters: Value| json!({ "protocol": 2, "adapters": adapters, "maxConcurrent": max, "workspaces": ["shared"] });
    let mut a = Worker::connect_as(&server, RUNTIME_A, KEY, capabilities(1, json!(["scripted"]))).await;
    admit(&server, &mut a).await;
    let mut b = Worker::connect_as(&server, RUNTIME_B, KEY_B, capabilities(2, json!(["scripted"]))).await;
    admit(&server, &mut b).await;

    sqlx::query(
        "insert into design_reviews (id, project_id, title, brief, mode) values ('dreview_parity', 'proj_parity', 'Checkout', 'Brief', 'annotated-spec')",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "insert into chat_turns (id, surface, chat_id, review_id, adapter, data)
         values ('dturn_parity', 'design', 'dreview_parity', 'dreview_parity', 'scripted',
                 jsonb_build_object('stage', 'brief', 'request', '{\"objective\":\"Design checkout\"}'::jsonb))",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"design\"}')").execute(&db).await.unwrap();
    let design = a.until(Some("lease")).await;
    b.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("a design turn takes the only slot of the first computer", &mut a, rows);
    t.step("the other computer gets nothing", &mut b, Value::Null);

    queue_runs(
        &db,
        &[
            ("run_d0_elsewhere", "scripted", Some("rt_elsewhere")),
            ("run_d1_unoffered", "unoffered", None),
            ("run_d2", "scripted", None),
            ("run_d3", "scripted", None),
            ("run_d4", "scripted", None),
        ],
    )
    .await;
    let granted = leases(&mut b, 2).await;
    assert_eq!(granted.iter().map(|lease| lease["runId"].clone()).collect::<Vec<_>>(), [json!("run_d2"), json!("run_d3")]);
    a.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("the full computer is skipped", &mut a, Value::Null);
    t.step("the other fills its slots oldest first, past a refused grant and an unoffered harness", &mut b, rows);

    let complete = json!({ "type": "complete", "surface": "design", "status": "failed", "error": "stopped" });
    a.send(with(&with(&fence(&design), json!({ "surface": "design" })), complete)).await;
    let next = a.until(Some("lease")).await;
    assert_eq!(next["runId"], "run_d4", "{next}");
    b.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("finishing the design turn frees the slot for the next run", &mut a, rows);
    t.step("the full computer gets nothing more", &mut b, Value::Null);

    b.send(with(&fence(&granted[0]), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status = 'completed' from runs where id = 'run_d2'").await;
    b.listen(Duration::from_secs(2)).await;
    a.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("a completion frees a slot that nothing queued can use", &mut b, rows);
    t.step("and nothing more is leased", &mut a, Value::Null);

    drop(server);
    db.close().await;
    database.close().await;
    t.steps
}

#[tokio::test(flavor = "multi_thread")]
async fn dispatch_is_the_same_whichever_side_decides_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = dispatch_transcript("typescript").await;
    let rust = dispatch_transcript("rust").await;
    for (expected, actual) in typescript.iter().zip(&rust) {
        assert_eq!(
            expected,
            actual,
            "step {} differs\n typescript: {}\n rust:       {}",
            expected["step"],
            serde_json::to_string_pretty(expected).unwrap(),
            serde_json::to_string_pretty(actual).unwrap()
        );
    }
    assert_eq!(typescript.len(), rust.len());
}
