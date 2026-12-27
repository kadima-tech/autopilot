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
pub const OTHER_KEY: &str = "x25519:AQECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
pub const SETTLE: Duration = Duration::from_millis(400);

pub struct Worker {
    pub runtime: &'static str,
    pub key: &'static str,
    pub capabilities: Value,
    pub socket: Option<Socket>,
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

    pub async fn hello_running(&mut self, incarnation: &str, active_runs: Option<&[&str]>) {
        self.hello_listing(incarnation, active_runs, None).await;
    }

    pub async fn hello_listing(&mut self, incarnation: &str, active_runs: Option<&[&str]>, active_leases: Option<&[&str]>) {
        let mut more = json!({});
        if let Some(runs) = active_runs {
            more["activeRuns"] = json!(runs);
        }
        if let Some(leases) = active_leases {
            more["activeLeases"] = json!(leases);
        }
        self.hello_with(incarnation, more).await;
    }

    pub async fn hello_with(&mut self, incarnation: &str, more: Value) {
        let mut hello = json!({
            "type": "hello", "runtimeId": self.runtime, "token": TOKEN, "name": "Parity worker",
            "host": "parity-host", "os": "linux", "arch": "x64", "incarnation": incarnation,
            "publicKey": self.key, "fingerprint": runtime_fingerprint(self.key).unwrap(), "machineId": "machine-parity",
            "capabilities": self.capabilities,
        });
        hello.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.send(hello).await;
    }

    pub async fn listen(&mut self, duration: Duration) {
        let socket = self.socket.as_mut().expect("an open socket");
        while let Ok(Some(Ok(message))) = tokio::time::timeout(duration, socket.next()).await {
            if let Message::Text(text) = message {
                keep(&mut self.received, serde_json::from_str(text.as_str()).unwrap());
            }
        }
    }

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
                    keep(&mut self.received, frame);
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

/// Confirmations are left out: the recorded transcripts have none.
fn keep(received: &mut Vec<Value>, frame: Value) {
    if frame["type"] != "complete.ok" {
        received.push(frame);
    }
}

pub async fn admit(server: &Server, worker: &mut Worker) {
    admit_with(server, worker, json!({})).await;
}

pub async fn admit_with(server: &Server, worker: &mut Worker, hello: Value) {
    worker.hello_with("inc_dispatch", hello).await;
    let ok = worker.until(Some("hello.ok")).await;
    let (status, answer) = server.call("POST", &format!("/api/runtimes/{}/approve", worker.runtime), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("plugins.update")).await;
    answer_probe(worker, &ok).await;
    worker.listen(SETTLE).await;
    worker.received.clear();
}

pub async fn answer_probe(worker: &mut Worker, ok: &Value) {
    let install_id = std::fs::read_to_string(ok["workspaceProbe"].as_str().expect("a workspace probe path")).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;
}

pub async fn execute(db: &PgPool, statement: &str) {
    sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
}

pub async fn wake(db: &PgPool) {
    execute(db, "select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").await;
}

pub async fn queue_run(db: &PgPool, id: &str) {
    queue_run_since(db, id, 0, None).await;
    wake(db).await;
}

pub async fn queue_run_since(db: &PgPool, id: &str, minutes_ago: i64, only_on: Option<&str>) {
    let only_on = only_on.map_or("null".to_string(), |runtime| format!("'{runtime}'"));
    for statement in [
        format!("insert into workstreams (id, project_id, title, branch, required_runtime_id) values ('ws_{id}', 'proj_parity', '{id}', '{id}', {only_on})"),
        format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
        format!(
            "insert into runs (id, task_id, workstream_id, adapter, status, created_at)
             values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'queued', now() - interval '{minutes_ago} minutes')"
        ),
    ] {
        execute(db, &statement).await;
    }
}

pub fn scripted_slots(count: i64) -> Value {
    json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": count, "workspaces": ["shared"], "supervisorChat": true })
}

pub async fn next_lease(worker: &mut Worker) -> Value {
    worker.received.clear();
    worker.until(Some("lease")).await
}

/// The leases since `received` was last cleared, once there are `count`. The database has a lease before its worker does.
pub async fn leases(worker: &mut Worker, count: usize) -> Vec<Value> {
    while worker.received.iter().filter(|frame| frame["type"] == "lease").count() < count {
        worker.until(Some("lease")).await;
    }
    worker.received.iter().filter(|frame| frame["type"] == "lease").cloned().collect()
}

pub async fn gets_no_lease(worker: &mut Worker) {
    worker.received.clear();
    worker.listen(SETTLE).await;
    let leases: Vec<&Value> = worker.received.iter().filter(|frame| frame["type"] == "lease").collect();
    assert!(leases.is_empty(), "{leases:?}");
}

pub async fn complete(worker: &mut Worker, lease: &Value) {
    worker.send(with(&fence(lease), json!({ "type": "complete", "status": "completed", "summary": "Done." }))).await;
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

/// From here on the database refuses every event of this kind, until [`accept_events`].
pub async fn refuse_events(db: &PgPool, kind: &str) {
    sqlx::raw_sql(&format!(
        "create sequence refused;
         create function refuse_event() returns trigger language plpgsql as $$ begin perform nextval('refused'); raise exception '% is refused', new.type; end $$;
         create trigger refuse_event before insert on events for each row when (new.type = '{kind}') execute function refuse_event();"
    ))
    .execute(db)
    .await
    .unwrap();
}

pub async fn refused(db: &PgPool, times: i64) {
    wait_for(db, &format!("select is_called and last_value >= {times} from refused")).await;
}

pub async fn accept_events(db: &PgPool) {
    sqlx::raw_sql("drop function refuse_event() cascade; drop sequence refused").execute(db).await.unwrap();
}

/// Holds back every write to `table` for which `when` is true, so a test can stop the server in the middle of one.
pub struct HeldBack(sqlx::pool::PoolConnection<sqlx::Postgres>);

const HELD_BACK: i64 = 7_302_026;
const WAITS_TO_WRITE: &str = "from pg_locks where locktype = 'advisory' and not granted and (classid::bigint << 32) + objid::bigint = 7302026";

impl HeldBack {
    pub async fn writes(db: &PgPool, table: &str, when: &str) -> HeldBack {
        let mut holder = db.acquire().await.unwrap();
        sqlx::query("select pg_advisory_lock($1)").bind(HELD_BACK).execute(&mut *holder).await.unwrap();
        sqlx::raw_sql(&format!(
            "create function hold_back() returns trigger language plpgsql as $$ begin perform pg_advisory_xact_lock_shared({HELD_BACK}); return new; end $$;
             create trigger hold_back before insert or update on {table} for each row when ({when}) execute function hold_back();"
        ))
        .execute(db)
        .await
        .unwrap();
        HeldBack(holder)
    }

    pub async fn events(db: &PgPool, kind: &str) -> HeldBack {
        HeldBack::writes(db, "events", &format!("new.type = '{kind}'")).await
    }

    /// Waits until the server is in the middle of such a write.
    pub async fn reached(&self, db: &PgPool) {
        wait_for(db, &format!("select exists (select 1 {WAITS_TO_WRITE})")).await;
    }

    /// Whether the transaction that is held back has this advisory lock.
    pub async fn holder_has(&self, db: &PgPool, lock: &str) -> bool {
        let has = format!("select exists (select 1 from pg_locks where locktype = 'advisory' and granted and (classid::bigint << 32) + objid::bigint = hashtextextended($1, 0) and pid in (select pid {WAITS_TO_WRITE}))");
        sqlx::query_scalar(&has).bind(lock).fetch_one(db).await.unwrap()
    }

    /// Undoes the write, as when the connection it came from is gone.
    pub async fn undo(self, db: &PgPool) {
        sqlx::query(&format!("select pg_terminate_backend(pid) {WAITS_TO_WRITE}")).execute(db).await.unwrap();
        wait_for(db, &format!("select not exists (select 1 {WAITS_TO_WRITE})")).await;
        self.release(db).await;
    }

    pub async fn release(mut self, db: &PgPool) {
        sqlx::query("select pg_advisory_unlock($1)").bind(HELD_BACK).execute(&mut *self.0).await.unwrap();
        sqlx::raw_sql("drop function hold_back() cascade").execute(db).await.unwrap();
    }
}

/// Plays another transaction of the server, one lock at a time, to show in which order the server takes the same locks.
pub struct Rival(sqlx::Transaction<'static, sqlx::Postgres>);

impl Rival {
    pub async fn holding(db: &PgPool, lock: &str) -> Rival {
        let mut tx = db.begin().await.unwrap();
        sqlx::query(lock).execute(&mut *tx).await.unwrap();
        Rival(tx)
    }

    pub async fn of_workstream(db: &PgPool, id: &str) -> Rival {
        let mut tx = db.begin().await.unwrap();
        autopilot_server::domain::projector::lock_workstream(&mut tx, id).await.unwrap();
        Rival(tx)
    }

    /// Waits until the server waits for this transaction, then takes the row it goes on to. That fails when the server
    /// already has the row, since each would wait for the other.
    pub async fn goes_on_to(mut self, db: &PgPool, table: &str, row: &str) {
        let pid: i32 = sqlx::query_scalar("select pg_backend_pid()").fetch_one(&mut *self.0).await.unwrap();
        wait_for(db, &format!("select exists (select 1 from pg_stat_activity where {pid} = any(pg_blocking_pids(pid)))")).await;
        let taken = sqlx::query(&format!("select 1 from {table} where {row} for update nowait")).execute(&mut *self.0).await;
        self.0.rollback().await.unwrap();
        assert_eq!(taken.expect("the server holds the row and waits for the lock before it").rows_affected(), 1);
    }
}

/// From here on the database refuses to commit an approval that waits without its card, or is answered and still has one.
pub async fn require_cards(db: &PgPool) {
    sqlx::raw_sql(
        "create function approval_matches_card() returns trigger language plpgsql as $$
         declare
           waits boolean := (select status = 'pending' from approvals where id = new.id);
         begin
           if waits <> exists (select 1 from attention_items where approval_id = new.id) then
             raise exception 'approval % was committed apart from its card (waits: %)', new.id, waits;
           end if;
           return null;
         end $$;
         create constraint trigger approval_matches_card after insert or update on approvals
           deferrable initially deferred for each row execute function approval_matches_card();",
    )
    .execute(db)
    .await
    .unwrap();
}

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

async fn mcp(server: &Server, token: &str, method: &str, params: Value) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let answer = server.http.post(format!("{}/api/mcp", server.base)).bearer_auth(token).json(&body).send().await.unwrap();
    answer.json().await.unwrap()
}

/// The platform tools a token may call.
pub async fn tool_names(server: &Server, token: &str) -> Vec<String> {
    let listed = mcp(server, token, "tools/list", json!({})).await;
    listed["result"]["tools"].as_array().into_iter().flatten().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect()
}

/// Calls a platform tool the way the agent of a run does.
pub async fn run_tool(server: &Server, token: &str, name: &str, arguments: Value) -> Result<Value, String> {
    let answer = mcp(server, token, "tools/call", json!({ "name": name, "arguments": arguments })).await;
    let Some(result) = answer.get("result") else { return Err(answer["error"].to_string()) };
    if result["isError"] == true {
        return Err(result["structuredContent"]["error"].as_str().unwrap_or_default().to_owned());
    }
    Ok(result["structuredContent"].clone())
}

pub fn lease_token(lease: &Value) -> &str {
    lease["tools"]["token"].as_str().unwrap()
}

pub fn fence(lease: &Value) -> Value {
    json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": lease["chat"]["surface"].as_str().unwrap_or("workstream") })
}

pub fn with(base: &Value, extra: Value) -> Value {
    let mut merged = base.clone();
    merged.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    merged
}


/// A signed-in Claude account in a locked vault.
pub async fn seed_claude_account(db: &PgPool) {
    for statement in [
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name, created_at) values ('prof_claude', 'claude', 'Work', now() - interval '1 day')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install',
            '{\"v\": 1, \"alg\": \"xchacha20poly1305-ietf\", \"nonce\": \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
    ] {
        execute(db, statement).await;
    }
}

/// Lets the connected worker open that account.
pub async fn share_claude_account(db: &PgPool) {
    sqlx::query("insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values ('vault_install', 'runtime', $1, $2, '{}'::jsonb)")
        .bind(RUNTIME)
        .bind(runtime_fingerprint(KEY).unwrap())
        .execute(db)
        .await
        .unwrap();
}
