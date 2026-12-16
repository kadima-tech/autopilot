//! `verification/approvals`: two answers to one approval, or an answer racing a cancel, settle once.

mod support;

use std::sync::Arc;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, rows_json};
use support::{lock_waiters, seed, start, Database, Server};

async fn seed_gate(db: &PgPool) {
    seed(db, &[
        "insert into projects (id, name, slug) values ('proj_race', 'Race', 'race')",
        "insert into workstreams (id, project_id, title, branch, status) values ('ws_race', 'proj_race', 'Race', 'race', 'queued')",
        "insert into tasks (id, workstream_id, title, objective) values ('task_race', 'ws_race', 'Race', 'Ask')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, attempt) values ('run_race', 'task_race', 'ws_race', 'claude', '', 'pending_approval', 1)",
        "insert into approvals (id, workstream_id, task_id, run_id, action, scope) values ('apv_race', 'ws_race', 'task_race', 'run_race', 'execute', '{}')",
    ])
    .await;
}

fn resolve(decision: &str) -> Value {
    command("approval.resolve", json!({ "approvalId": "apv_race", "decision": decision }))
}

fn send(server: &Arc<Server>, body: Value) -> tokio::task::JoinHandle<(u16, Value)> {
    let server = server.clone();
    tokio::spawn(async move { server.call("POST", "/api/commands", Some(&body)).await })
}

async fn held_approval(db: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut held = db.begin().await.unwrap();
    sqlx::query("select id from approvals where id = 'apv_race' for update").execute(&mut *held).await.unwrap();
    held
}

async fn settled(db: &PgPool) -> Value {
    rows_json(
        db,
        "select a.status as approval, r.status as run,
                (select count(*) from events e where e.type = 'approval.resolved' and e.payload->>'approvalId' = 'apv_race') as resolved
           from approvals a join runs r on r.id = a.run_id where a.id = 'apv_race'",
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_the_user_cancels_while_its_approval_is_answered_stays_cancelled() {
    let Some(database) = Database::open().await else { return };
    let server = Arc::new(start(&database.data_dir(), &database.url).await);
    let db = database.pool().await;
    seed_gate(&db).await;

    let held = held_approval(&db).await;
    let approve = send(&server, resolve("approved"));
    lock_waiters(&db, "update approvals", 1).await;
    let cancel = send(&server, command("run.cancel", json!({ "runId": "run_race" })));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    held.commit().await.unwrap();
    approve.await.unwrap();
    assert_eq!(cancel.await.unwrap().0, 200);

    let state = settled(&db).await;
    assert_eq!(state[0]["run"], "cancelled", "a cancelled run is never queued again: {state}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approve_and_a_deny_at_once_settle_on_one_answer() {
    let Some(database) = Database::open().await else { return };
    let server = Arc::new(start(&database.data_dir(), &database.url).await);
    let db = database.pool().await;
    seed_gate(&db).await;

    let held = held_approval(&db).await;
    let approve = send(&server, resolve("approved"));
    let deny = send(&server, resolve("denied"));
    lock_waiters(&db, "", 2).await;
    held.commit().await.unwrap();
    let answers = [approve.await.unwrap().1, deny.await.unwrap().1];

    let state = settled(&db).await;
    assert_eq!(state[0]["resolved"], 1, "one answer is recorded: {state} {answers:?}");
    let expected_run = if state[0]["approval"] == "approved" { "queued" } else { "cancelled" };
    assert_eq!(state[0]["run"], expected_run, "the run follows the recorded answer: {state}");
    assert_eq!(answers.iter().filter(|answer| answer["ok"] == true).count(), 1, "the other answer is refused: {answers:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_merge_does_not_wait_on_an_approval_nobody_can_answer() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let _server = start(&database.data_dir(), &database.url).await;
    seed(&db, &[
        "insert into projects (id, name, slug) values ('proj_orphan', 'Orphan', 'orphan')",
        "insert into workstreams (id, project_id, title, branch, status) values ('ws_orphan', 'proj_orphan', 'Orphan', 'orphan', 'ready_to_merge')",
        "insert into tasks (id, workstream_id, title, objective) values ('task_orphan', 'ws_orphan', 'Orphan', 'Ask')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_ended', 'task_orphan', 'ws_orphan', 'claude', 'completed'),
           ('run_cancelled', 'task_orphan', 'ws_orphan', 'claude', 'cancelled'),
           ('run_live', 'task_orphan', 'ws_orphan', 'claude', 'running')",
        "insert into approvals (id, workstream_id, task_id, run_id, action, scope) values
           ('apv_tool_ended', 'ws_orphan', 'task_orphan', 'run_ended', 'tool', '{}'),
           ('apv_exec_cancelled', 'ws_orphan', 'task_orphan', 'run_cancelled', 'execute', '{}'),
           ('apv_commit_limit', 'ws_orphan', 'task_orphan', 'run_ended', 'commit_limit', '{}')",
    ])
    .await;
    let waiting = autopilot_server::domain::approval_resolution::waiting_on_a_person(&db, "ws_orphan").await.unwrap();
    assert_eq!(waiting, 1, "only the commit-limit card can still be answered");

    sqlx::query("insert into approvals (id, workstream_id, task_id, run_id, action, scope) values ('apv_tool_live', 'ws_orphan', 'task_orphan', 'run_live', 'tool', '{}')").execute(&db).await.unwrap();
    let waiting = autopilot_server::domain::approval_resolution::waiting_on_a_person(&db, "ws_orphan").await.unwrap();
    assert_eq!(waiting, 2, "a live run's tool call still waits for its person");
}
