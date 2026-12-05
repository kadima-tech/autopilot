//! The last paths the all-rust control plane (`AUTOPILOT_WORKER_HUB=rust`,
//! `AUTOPILOT_PLUGIN_HOST=rust`) used to ask of the TypeScript API ("What is
//! left" in `docs/server.md`): a message to a workstream and its chat's
//! sends, steers, stops and deliveries. Each is held to what the TypeScript
//! side did, either as a scripted worker's transcript compared between the
//! TypeScript hub and the all-rust control plane, or as a recorded group.

mod support;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, normalize, rows_json};
use support::worker::{admit, fence, mask, wait_for, with, Worker, SETTLE};
use support::{start_with, Database, Side};

const ALL_RUST: &[(&str, &str)] = &[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust")];

static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(pmsg|att|task|run|lease)_[0-9a-f]{10}\b").unwrap());
static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b").unwrap());

struct Transcript {
    base: String,
    data_dir: String,
    steps: Vec<Value>,
}

impl Transcript {
    fn clean(&self, value: &Value) -> Value {
        fn ids(value: &Value) -> Value {
            match value {
                Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), ids(value))).collect()),
                Value::Array(items) => Value::Array(items.iter().map(ids).collect()),
                Value::String(text) => json!(UUID.replace_all(&GENERATED.replace_all(text, "$1_<generated>"), "<uuid>")),
                other => other.clone(),
            }
        }
        normalize(&ids(&mask(value, &self.base, &self.data_dir)), true)
    }

    fn step(&mut self, name: &str, worker: &mut Worker, answer: Value, rows: Value) {
        let received: Vec<Value> = worker.received.drain(..).map(|frame| self.clean(&frame)).collect();
        let step = json!({ "step": name, "answer": self.clean(&answer), "received": received, "rows": self.clean(&rows) });
        self.steps.push(step);
    }
}

fn compare(typescript: &[Value], sides: &[(&str, Vec<Value>)]) {
    for (name, steps) in sides {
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

async fn chat_rows(db: &PgPool) -> Value {
    json!({
        "runs": rows_json(db, "select r.status, r.mode, r.adapter, r.model, r.attempt, r.finished_at is not null as finished, t.title, t.objective, t.risk, t.routing
                                 from runs r join tasks t on t.id = r.task_id where r.workstream_id = 'ws_chat' order by r.created_at, r.id").await,
        "events": rows_json(db, "select type, actor_id, payload, run_id is not null as has_run from events where workstream_id = 'ws_chat' order by seq").await,
        "pending": rows_json(db, "select request_key, position, text, mode, status, error, turn_id is not null as delivered_to from chat_pending_messages order by position").await,
        "requests": rows_json(db, "select request_key, status, result from chat_requests order by request_key").await,
        "steering": rows_json(db, "select count(*)::int as interrupts from run_steering_interrupts").await,
        "attachments": rows_json(db, "select name, mime_type, size, workstream_id, task_id is not null as linked from attachments order by created_at").await,
    })
}

/// A steer waits for the run it stops to end, so it starts on top of the
/// work that run kept, and starts one run: the stopped run's end does not
/// queue it again.
fn steered_once(steps: &[Value]) {
    let at = |name: &str| steps.iter().find(|step| step["step"] == name).unwrap_or_else(|| panic!("no step {name}"));
    let objectives = |step: &Value| -> Vec<String> {
        step["rows"]["runs"].as_array().unwrap().iter().map(|run| run["objective"].as_str().unwrap_or_default().to_string()).collect()
    };
    for (stopping, steer) in [("a steer stops the run and keeps its work", "Stop and fix the build"), ("workstream.message steers the running one", "Right away")] {
        let step = at(stopping);
        assert!(!objectives(step).iter().any(|objective| objective == steer), "{steer:?} started before the stopped run ended: {step:#}");
    }
    let last = objectives(steps.last().unwrap());
    let mut distinct = last.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), last.len(), "a message started more than one run: {last:?}");
}

/// The leases the worker received, by run, so a step can end whichever run holds the workstream.
#[derive(Default)]
struct Leases(std::collections::HashMap<String, Value>);

impl Leases {
    /// Wait until no run of the workstream is still queued, then for the frames that follow.
    async fn settle(&mut self, worker: &mut Worker, db: &PgPool) {
        wait_for(db, "select not exists (select 1 from runs where workstream_id = 'ws_chat' and status = 'queued')").await;
        worker.listen(SETTLE * 2).await;
        for frame in worker.received.iter().filter(|frame| frame["type"] == "lease") {
            self.0.insert(frame["runId"].as_str().unwrap().to_string(), frame.clone());
        }
    }

    async fn oldest(&self, db: &PgPool) -> String {
        self.running(db).await.expect("a leased run")
    }

    async fn running(&self, db: &PgPool) -> Option<String> {
        sqlx::query_scalar("select id from runs where workstream_id = 'ws_chat' and status in ('leased','running') order by created_at, id limit 1")
            .fetch_optional(db)
            .await
            .unwrap()
    }

    async fn complete(&mut self, worker: &mut Worker, db: &PgPool, run: &str, status: &str) {
        let lease = self.0.get(run).unwrap_or_else(|| panic!("no lease for {run}")).clone();
        worker.send(with(&fence(&lease), json!({ "type": "complete", "status": status, "summary": format!("{status} by the worker") }))).await;
        wait_for(db, &format!("select status in ('completed','failed','cancelled') from runs where id = '{run}'")).await;
        self.settle(worker, db).await;
    }
}

async fn post(server: &support::Server, kind: &str, payload: Value) -> Value {
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&command(kind, payload))).await;
    json!({ "status": status, "answer": answer })
}

fn chat(text: &str, key: &str, extra: Value) -> Value {
    let mut payload = json!({ "ref": { "surface": "workstream", "id": "ws_chat" }, "text": text, "requestKey": key });
    payload.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    payload
}

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// A workstream's chat against one control plane: a follow-up started, a
/// message queued behind it and a steer that stops the run keeping its work,
/// the steer and then the queued message delivered as the runs end, a stop,
/// the `workstream.message` command, and the refusals.
async fn workstream_chat(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_chat', 'Chat', 'chat')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_chat', 'proj_chat', 'Chat', 'chat')",
        "insert into tasks (id, workstream_id, title, objective, risk) values ('task_first', 'ws_chat', 'First', 'Start', 'low')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, created_at) values ('run_first', 'task_first', 'ws_chat', 'scripted', 'scripted/deterministic', 'completed', now() - interval '1 hour')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    let mut leases = Leases::default();
    let answer = post(&server, "chat.send", chat("Add the tests", "req-1", json!({ "attachments": [{ "name": "shot.png", "mimeType": "image/png", "data": PIXEL }] }))).await;
    leases.settle(&mut worker, &db).await;
    t.step("a follow-up starts and is leased", &mut worker, answer, chat_rows(&db).await);

    let answer = post(&server, "chat.send", chat("Add the tests", "req-1", json!({}))).await;
    t.step("the same request key answers again", &mut worker, answer, chat_rows(&db).await);

    let answer = post(&server, "chat.send", chat("Also the docs", "req-2", json!({}))).await;
    leases.settle(&mut worker, &db).await;
    t.step("a message waits behind the run", &mut worker, answer, chat_rows(&db).await);

    let stopped = leases.oldest(&db).await;
    let answer = post(&server, "chat.send", chat("Stop and fix the build", "req-3", json!({ "interrupt": true }))).await;
    worker.until(Some("cancel")).await;
    leases.settle(&mut worker, &db).await;
    t.step("a steer stops the run and keeps its work", &mut worker, answer, chat_rows(&db).await);

    leases.complete(&mut worker, &db, &stopped, "cancelled").await;
    t.step("the stopped run ends", &mut worker, json!(null), chat_rows(&db).await);

    for round in 1..=4 {
        let Some(running) = leases.running(&db).await else { break };
        leases.complete(&mut worker, &db, &running, "completed").await;
        t.step(&format!("the running run completes ({round})"), &mut worker, json!(null), chat_rows(&db).await);
    }

    let answer = post(&server, "workstream.message", json!({ "workstreamId": "ws_chat", "text": "  One more thing  " })).await;
    leases.settle(&mut worker, &db).await;
    t.step("workstream.message starts a follow-up", &mut worker, answer, chat_rows(&db).await);

    let running = leases.running(&db).await.expect("a running run");
    let answer = post(&server, "chat.stop", json!({ "ref": { "surface": "workstream", "id": "ws_chat" } })).await;
    worker.until(Some("cancel")).await;
    t.step("a stop cancels the run", &mut worker, answer, chat_rows(&db).await);
    leases.complete(&mut worker, &db, &running, "cancelled").await;
    t.step("the cancelled run ends", &mut worker, json!(null), chat_rows(&db).await);

    let answer = post(&server, "chat.stop", json!({ "ref": { "surface": "workstream", "id": "ws_chat" } })).await;
    t.step("nothing to stop", &mut worker, answer, chat_rows(&db).await);

    let answer = post(&server, "chat.pending.deliver", json!({ "ref": { "surface": "workstream", "id": "ws_chat" } })).await;
    t.step("nothing to deliver", &mut worker, answer, chat_rows(&db).await);

    let mut refusals = Vec::new();
    for (kind, payload) in [
        ("workstream.message", json!({ "workstreamId": "ws_chat", "text": "   " })),
        ("workstream.message", json!({ "workstreamId": "ws_missing", "text": "Hello" })),
        ("workstream.message", json!({ "workstreamId": "ws_chat", "text": "Bad", "attachments": [{ "name": "a.txt", "mimeType": "text/plain", "data": "aGk=" }] })),
        ("chat.send", chat("Other harness", "req-4", json!({ "adapter": "claude" }))),
        ("chat.send", json!({ "ref": { "surface": "workstream", "id": "ws_missing" }, "text": "Hi", "requestKey": "req-5" })),
        ("chat.pending.deliver", json!({ "ref": { "surface": "workstream", "id": "ws_chat" }, "id": "pmsg_missing" })),
    ] {
        refusals.push(json!({ "kind": kind, "payload": payload, "answer": post(&server, kind, payload.clone()).await }));
    }
    t.step("refusals", &mut worker, json!(refusals), chat_rows(&db).await);

    let answer = post(&server, "workstream.message", json!({ "workstreamId": "ws_chat", "text": "Again" })).await;
    leases.settle(&mut worker, &db).await;
    let steered = leases.running(&db).await.expect("a running run");
    t.step("another follow-up", &mut worker, answer, chat_rows(&db).await);

    let answer = post(&server, "workstream.message", json!({ "workstreamId": "ws_chat", "text": "Right away", "interrupt": true })).await;
    worker.until(Some("cancel")).await;
    leases.settle(&mut worker, &db).await;
    t.step("workstream.message steers the running one", &mut worker, answer, chat_rows(&db).await);

    leases.complete(&mut worker, &db, &steered, "cancelled").await;
    t.step("the steered run ends", &mut worker, json!(null), chat_rows(&db).await);

    let steps = t.steps;
    steered_once(&steps);
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workstream_chat_is_the_same_whichever_side_runs_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = workstream_chat(&[("AUTOPILOT_WORKER_HUB", "typescript")]).await;
    let all_rust = workstream_chat(ALL_RUST).await;
    compare(&typescript, &[("all rust", all_rust)]);
}

const DISCOVERY_AGENT: &str = "autopilot.discovery/agent";

async fn discovery_rows(db: &PgPool) -> Value {
    json!({
        "ticket": rows_json(db, "select status, discovery->>'status' as verdict, discovery->'asked' as asked, discovery->'missingAccess' as missing from project_tasks where id = 'ptask_disc'").await,
        "requests": rows_json(db, "select conversation_id, turn_id, request_key, name, purpose, destination, secret, required, requested_scope, status, project_task_id from configuration_requests order by created_at, request_key").await,
        "actions": rows_json(db, "select conversation_id, turn_id, action, reason, status, project_task_id from planning_actions order by created_at").await,
        "events": rows_json(db, "select chat_surface, chat_id, type, payload - 'request' as payload, payload->'request'->>'name' as requested from events where chat_id = 'pconv_disc' order by seq").await,
    })
}

/// A discovery turn that finds the ticket blocked on a value and a
/// repository the project lacks: the planning flows ask the user for both
/// (`discovery.request`), then saving the value starts nothing while the
/// repository is still missing.
async fn discovery_requests(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let scratch = tempfile::tempdir().unwrap();
    let path = support::failing_clis(scratch.path());
    let mut envs = envs.to_vec();
    envs.extend([("PATH", path.as_str()), ("GITHUB_TOKEN", ""), ("GH_TOKEN", ""), ("GITLAB_TOKEN", ""), ("GL_TOKEN", ""), ("CI_RESPONDER_POLL_MS", "0")]);
    let server = start_with(&data_dir, &database.url, &envs).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_disc', 'Billing', 'billing')",
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_disc', 'proj_disc', 'Project manager', 'pm')",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values ('ptask_disc', 'proj_disc', 'Charge cards', 'Take payments.', 'backlog', 0, 'feature')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    sqlx::query(
        "insert into node_turns (id, project_id, agent, project_task_id, adapter, title, objective)
         values ('nturn_disc', 'proj_disc', $1, 'ptask_disc', 'scripted', 'Discovery: Charge cards', 'Ticket: ptask_disc
Actor: local-user
Trigger: drag
Title: Charge cards')",
    )
    .bind(DISCOVERY_AGENT)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&db).await.unwrap();
    let lease = worker.until(Some("lease")).await;
    worker.received.clear();

    let output = json!({
        "summary": "Payments need a key and the billing service.",
        "inspected": ["the README"],
        "couldNotInspect": [],
        "risks": [],
        "gaps": [
            { "kind": "credential", "summary": "No Stripe key", "unblock": "Provide it", "request": { "kind": "config", "key": "STRIPE_API_KEY", "name": "Stripe API key", "purpose": "To charge cards", "scope": "project", "secret": true } },
            { "kind": "repository", "summary": "The billing service is elsewhere", "unblock": "Link it", "request": { "kind": "repository", "forge": "github", "fullName": "acme/billing" } },
        ],
    });
    let fenced = json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": DISCOVERY_AGENT });
    worker.send(with(&fenced, json!({ "type": "complete", "status": "completed", "summary": "Inspected", "output": output }))).await;
    wait_for(&db, "select exists (select 1 from project_tasks where id = 'ptask_disc' and discovery ? 'asked')").await;
    worker.listen(SETTLE).await;
    t.step("a blocked verdict asks for what it lacks", &mut worker, json!(null), discovery_rows(&db).await);

    let request: String = sqlx::query_scalar("select id from configuration_requests where request_key = 'STRIPE_API_KEY'").fetch_one(&db).await.unwrap();
    let answer = post(&server, "config.value.save", json!({ "requestId": request, "value": "sk_test_1", "scope": "project" })).await;
    worker.listen(SETTLE).await;
    t.step("the value is saved; the ticket still waits for its repository", &mut worker, answer, discovery_rows(&db).await);

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_discovery_asks_the_same_whichever_side_runs_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = discovery_requests(&[]).await;
    let all_rust = discovery_requests(ALL_RUST).await;
    compare(&typescript, &[("all rust", all_rust)]);
}

async fn project_rows(db: &PgPool) -> Value {
    json!({
        "project": rows_json(db, "select name, description, stage, configuration from projects where id = 'proj_up'").await,
        "approvals": rows_json(db, "select id, status, note, resolved_by from approvals order by id").await,
        "events": rows_json(db, "select workstream_id, type, actor_id, payload from events where workstream_id = 'ws_up' order by seq").await,
    })
}

/// `project.update` with both switches at `rust`: its refusals, a rename, a
/// configuration that keeps the stored workflow and the agent's playbook
/// marks, and turning on tool auto-approval, which releases the waiting tool
/// calls but the always-ask one and the one whose run ended.
#[tokio::test(flavor = "multi_thread")]
async fn project_update_answers_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust"), ("CI_RESPONDER_POLL_MS", "0")]).await;
    let db = database.pool().await;
    let configuration = json!({
        "workflow": { "version": 2, "nodes": [], "edges": [] },
        "keep": 1,
        "playbook": {
            "test": "pnpm test", "build": "pnpm build",
            "recorded": {
                "test": { "by": "agent", "runId": "run_old", "workstreamId": "ws_up", "at": "2026-01-01T00:00:00.000Z" },
                "build": { "by": "agent", "runId": "run_old", "workstreamId": "ws_up", "at": "2026-01-01T00:00:00.000Z", "note": "slow" },
            },
        },
    });
    sqlx::query("insert into projects (id, name, slug, description, stage, configuration) values ('proj_up', 'Update', 'update', 'Before', 'nonsense', $1)")
        .bind(&configuration)
        .execute(&db)
        .await
        .unwrap();
    for statement in [
        "insert into workstreams (id, project_id, title, branch) values ('ws_up', 'proj_up', 'Up', 'up')",
        "insert into tasks (id, workstream_id, title, objective) values ('task_up', 'ws_up', 'Up', 'Do')",
        "insert into runs (id, task_id, workstream_id, adapter, status, created_at) values
           ('run_live', 'task_up', 'ws_up', 'claude', 'running', now() - interval '2 minutes'),
           ('run_over', 'task_up', 'ws_up', 'claude', 'completed', now() - interval '3 minutes')",
        r#"insert into approvals (id, workstream_id, task_id, run_id, action, scope, requested_at) values
           ('apv_a', 'ws_up', 'task_up', 'run_live', 'tool', '{"rule": "bash:npm test"}', now() - interval '9 minutes'),
           ('apv_b', 'ws_up', 'task_up', 'run_live', 'tool', '{"alwaysAsk": true}', now() - interval '8 minutes'),
           ('apv_c', 'ws_up', 'task_up', 'run_over', 'tool', '{}', now() - interval '7 minutes'),
           ('apv_d', 'ws_up', 'task_up', 'run_live', 'tool', '{}', now() - interval '6 minutes')"#,
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    let mut check = support::parity::Check::new(&server, "last-paths-project-update");
    for payload in [
        json!({ "projectId": "proj_missing", "name": "x" }),
        json!({ "projectId": "proj_up", "name": "   " }),
        json!({ "projectId": "proj_up", "name": "  Renamed  ", "description": "After" }),
        json!({ "projectId": "proj_up", "stage": "paused", "configuration": { "keep": 2, "workflow": { "replaced": true }, "playbook": { "test": " pnpm test ", "build": "pnpm build --release" } } }),
        json!({ "projectId": "proj_up", "configuration": { "keep": 3, "autoApproveTools": true, "playbook": { "test": "pnpm test" } } }),
        json!({ "projectId": "proj_up", "configuration": { "keep": 4, "autoApproveTools": true } }),
    ] {
        let body = command("project.update", payload.clone());
        check.call("POST", "/api/commands", Some(body)).await;
        check.observe(&format!("project.update {payload} leaves"), None, (200, project_rows(&db).await));
    }
    let failures = check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
