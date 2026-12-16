//! `verification/continuation`: messages to a workstream start one follow-up run at a time.

mod support;

use std::sync::Arc;

use serde_json::json;
use sqlx::PgPool;

use support::parity::command;
use support::{lock_waiters, seed, start, Database};

/// A workstream whose last run has finished.
async fn seed_idle(db: &PgPool) {
    seed(db, &[
        "insert into projects (id, name, slug) values ('proj_cont', 'Cont', 'cont')",
        "insert into workstreams (id, project_id, title, branch, status) values ('ws_cont', 'proj_cont', 'Cont', 'cont', 'completed')",
        "insert into tasks (id, workstream_id, title, objective) values ('task_cont', 'ws_cont', 'Cont', 'Build it')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, attempt) values ('run_cont', 'task_cont', 'ws_cont', 'scripted', 'scripted/deterministic', 'completed', 1)",
        "insert into events (workstream_id, run_id, type, payload) values
           ('ws_cont', 'run_cont', 'run.queued', '{\"runId\": \"run_cont\"}'), ('ws_cont', 'run_cont', 'run.completed', '{\"runId\": \"run_cont\"}')",
    ])
    .await;
}

/// `OneWorkingRun` in `verification/continuation`.
#[tokio::test(flavor = "multi_thread")]
async fn two_messages_to_an_idle_workstream_start_one_run() {
    let Some(database) = Database::open().await else { return };
    let server = Arc::new(start(&database.data_dir(), &database.url).await);
    let db = database.pool().await;
    seed_idle(&db).await;

    let mut held = db.begin().await.unwrap();
    sqlx::query("select pg_advisory_xact_lock(hashtextextended('ws_cont', 0))").execute(&mut *held).await.unwrap();
    let sending: Vec<_> = ["Add the tests", "Also the docs"]
        .into_iter()
        .map(|text| {
            let server = server.clone();
            let body = command("workstream.message", json!({ "workstreamId": "ws_cont", "text": text }));
            tokio::spawn(async move { server.call("POST", "/api/commands", Some(&body)).await })
        })
        .collect();
    lock_waiters(&db, "", 2).await;
    held.commit().await.unwrap();
    let mut answers = Vec::new();
    for message in sending {
        answers.push(message.await.unwrap());
    }

    let working: i64 = sqlx::query_scalar("select count(*) from runs where workstream_id = 'ws_cont' and status <> 'completed'").fetch_one(&db).await.unwrap();
    let runs = support::parity::rows_json(&db, "select r.id, r.status, r.mode, t.objective from runs r join tasks t on t.id = r.task_id where r.workstream_id = 'ws_cont' order by r.created_at").await;
    assert_eq!(working, 1, "{answers:?} {runs}");
}
