//! A control-plane restart while a taken completion is still being finished
//! (`CompletedRunNotRerun` in `verification/leases`): the completion was
//! fenced and the run row written, and the capture step was still running
//! on the worker when the server stopped. The restarted server must finish
//! the run from the completion it took, not queue it to run again.

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::rows_json;
use support::worker::{admit, fence, wait_for, with, Worker};
use support::{start, Database};

const RUN: &str = "run_taken";

async fn events(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar("select type from events where run_id = $1 order by seq").bind(RUN).fetch_all(db).await.unwrap()
}

#[tokio::test]
async fn a_restart_while_a_taken_completion_is_finishing_does_not_rerun_the_run() {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    // A capture command the scripted worker never answers keeps `complete_run` in its capture step.
    let configuration = json!({ "playbook": { "capture": "capture-the-screen" } });
    sqlx::query("insert into projects (id, name, slug, configuration) values ('proj_lease', 'Lease', 'lease', $1)").bind(&configuration).execute(&db).await.unwrap();
    for statement in [
        "insert into workstreams (id, project_id, title, branch, workspace_mode) values ('ws_taken', 'proj_lease', 'Taken', 'taken', 'forge')",
        "insert into tasks (id, workstream_id, title) values ('task_taken', 'ws_taken', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_taken', 'task_taken', 'ws_taken', 'scripted', 'queued')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&db).await.unwrap();
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], RUN, "{lease}");
    let complete = json!({ "type": "complete", "status": "completed", "summary": "done", "changedPaths": ["src/App.tsx"] });
    worker.send(with(&fence(&lease), complete)).await;
    let capture = worker.until(Some("workspace.exec")).await;
    assert_eq!(capture["action"], "capture", "{capture}");
    let taken = rows_json(&db, "select r.status, r.summary, r.finished_at is not null as finished, l.status as lease from runs r join leases l on l.run_id = r.id where r.id = 'run_taken'").await;
    assert_eq!(taken, json!([{ "status": "running", "summary": "done", "finished": true, "lease": "completed" }]), "the completion is taken and the capture step runs");

    drop(server);
    worker.until(None).await;
    let server = start(&data_dir, &database.url).await;
    wait_for(&db, "select status not in ('leased', 'running') from runs where id = 'run_taken'").await;

    let run: Value = rows_json(&db, "select status, summary, finished_at is not null as finished from runs where id = 'run_taken'").await;
    assert_eq!(run, json!([{ "status": "completed", "summary": "done", "finished": true }]), "the run is finished from the completion it sent");
    let kinds = events(&db).await;
    assert!(!kinds.iter().any(|kind| kind == "run.interrupted"), "a finished run is not interrupted: {kinds:?}");
    assert_eq!(kinds.iter().filter(|kind| *kind == "run.completed").count(), 1, "{kinds:?}");
    let leases: i64 = sqlx::query_scalar("select count(*) from leases where run_id = $1").bind(RUN).fetch_one(&db).await.unwrap();
    assert_eq!(leases, 1, "the run is never leased again");
    drop(server);
    database.close().await;
}
