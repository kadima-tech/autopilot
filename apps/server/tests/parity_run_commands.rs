//! `run.cancel` and `run.message` answer as recorded, with the events and run
//! rows they leave (`tests/support/parity.rs`; `docs/server.md` says how a
//! group is recorded).

mod support;

use serde_json::{json, Value};

use support::parity::{command, rows_json, Check};
use support::{start, Database};

#[tokio::test(flavor = "multi_thread")]
async fn run_commands_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_runs', 'Runs', 'runs')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_runs', 'proj_runs', 'Runs', 'runs')",
        "insert into tasks (id, workstream_id, title) values ('task_runs', 'ws_runs', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_queued', 'task_runs', 'ws_runs', 'scripted', 'queued'),
           ('run_finished', 'task_runs', 'ws_runs', 'scripted', 'completed')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    let mut check = Check::new(&server, "run-commands");
    let left = |db: sqlx::PgPool| async move {
        json!({
            "events": rows_json(&db, "select run_id, type, actor_id, payload from events where workstream_id = 'ws_runs' order by seq").await,
            "runs": rows_json(&db, "select id, status, finished_at is not null as finished from runs where workstream_id = 'ws_runs' order by id").await,
        })
    };
    let post = async |check: &mut Check<'_>, kind: &str, payload: Value| {
        let answer = check.call("POST", "/api/commands", Some(command(kind, payload))).await;
        check.observe(&format!("{kind} leaves"), None, (200, left(db.clone()).await));
        answer
    };
    post(&mut check, "run.message", json!({ "runId": "run_queued", "text": "Also update the docs" })).await;
    post(&mut check, "run.message", json!({ "runId": "run_missing", "text": "hello" })).await;
    post(&mut check, "run.message", json!({ "runId": "run_queued", "text": "" })).await;
    post(&mut check, "run.cancel", json!({ "runId": "run_missing" })).await;
    post(&mut check, "run.cancel", json!({ "runId": "run_queued" })).await;
    post(&mut check, "run.cancel", json!({ "runId": "run_queued" })).await;
    post(&mut check, "run.cancel", json!({ "runId": "run_finished" })).await;
    post(&mut check, "run.cancel", json!({})).await;
    let failures = check.finish();

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
