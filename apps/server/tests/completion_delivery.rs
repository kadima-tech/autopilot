mod support;

use autopilot_server::domain::lease_fence::{fence_lease_ending, Fence};
use autopilot_server::domain::run_completion::give_up;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::command;
use support::worker::{
    accept_events, admit, answer_probe, execute, fence, next_lease, queue_run, refuse_events, refused, seed_claude_account, share_claude_account, wait_for, with, Worker, KEY,
    RUNTIME,
};
use support::{start, Database, Server};

const RUN: &str = "run_done";

async fn leased(server: &Server, db: &PgPool) -> (Worker, Value) {
    execute(db, "insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").await;
    let mut worker = Worker::connect(server).await;
    admit(server, &mut worker).await;
    queue_run(db, RUN).await;
    let lease = next_lease(&mut worker).await;
    assert_eq!(lease["runId"], RUN, "{lease}");
    (worker, lease)
}

fn done(lease: &Value) -> Value {
    with(&fence(lease), json!({ "type": "complete", "status": "completed", "summary": "Done." }))
}

async fn confirmed(worker: &mut Worker, lease: &Value) {
    worker.received.clear();
    let ok = worker.until(Some("complete.ok")).await;
    assert_eq!(ok, json!({ "type": "complete.ok", "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"] }));
    assert!(!worker.received.iter().any(|frame| frame["type"] == "error"), "{:?}", worker.received);
}

/// The worker is back after a break, with the completion it still keeps.
async fn back(server: &Server, lease: &Value) -> Worker {
    let mut worker = Worker::connect(server).await;
    worker.hello_listing("inc_dispatch", Some(&[RUN]), Some(&[lease["leaseId"].as_str().unwrap()])).await;
    let ok = worker.until(Some("hello.ok")).await;
    answer_probe(&mut worker, &ok).await;
    worker
}

async fn ended_once(db: &PgPool) {
    wait_for(db, "select status = 'completed' from runs where id = 'run_done'").await;
    let counted: Vec<(String, i64)> = sqlx::query_as(
        "select type, count(*) from events where run_id = $1 and type in ('run.leased', 'run.completed', 'run.failed', 'run.interrupted') group by type order by type",
    )
    .bind(RUN)
    .fetch_all(db)
    .await
    .unwrap();
    let counted: Vec<(&str, i64)> = counted.iter().map(|(kind, count)| (kind.as_str(), *count)).collect();
    assert_eq!(counted, [("run.completed", 1), ("run.leased", 1)]);
    let leases: Vec<String> = sqlx::query_scalar("select status from leases where run_id = $1").bind(RUN).fetch_all(db).await.unwrap();
    assert_eq!(leases, ["completed"], "it was leased once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completion_is_confirmed_each_time_it_is_sent_and_ends_the_run_once() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let (mut worker, lease) = leased(&server, &db).await;

    worker.send(done(&lease)).await;
    confirmed(&mut worker, &lease).await;
    worker.send(done(&lease)).await;
    confirmed(&mut worker, &lease).await;
    ended_once(&db).await;
    worker.send(done(&lease)).await;
    confirmed(&mut worker, &lease).await;

    worker.received.clear();
    let mut older = done(&lease);
    older["leaseId"] = json!("lease_of_another_time");
    worker.send(older).await;
    let refused = worker.until(Some("error")).await;
    assert_eq!(refused["leaseId"], "lease_of_another_time", "{refused}");
    ended_once(&db).await;

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completion_the_server_never_got_is_taken_when_the_worker_repeats_it_after_a_restart() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let (worker, lease) = leased(&server, &db).await;
    drop((server, worker));

    let server = start(&database.data_dir(), &database.url).await;
    let mut worker = back(&server, &lease).await;
    worker.send(done(&lease)).await;
    confirmed(&mut worker, &lease).await;
    wait_for(&db, "select status = 'completed' from runs where id = 'run_done'").await;
    let completed: i64 = sqlx::query_scalar("select count(*) from events where run_id = $1 and type = 'run.completed'").bind(RUN).fetch_one(&db).await.unwrap();
    let leases: i64 = sqlx::query_scalar("select count(*) from leases where run_id = $1").bind(RUN).fetch_one(&db).await.unwrap();
    assert_eq!((completed, leases), (1, 1));

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completion_taken_by_a_server_that_stopped_is_confirmed_by_the_next_and_ends_the_run_once() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let (mut worker, lease) = leased(&server, &db).await;
    refuse_events(&db, "run.completed").await;
    worker.send(done(&lease)).await;
    refused(&db, 1).await;
    drop((server, worker));

    let server = start(&database.data_dir(), &database.url).await;
    let mut worker = back(&server, &lease).await;
    worker.send(done(&lease)).await;
    confirmed(&mut worker, &lease).await;
    accept_events(&db).await;
    ended_once(&db).await;

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_ending_could_not_be_stored_ends_without_a_restart() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let (mut worker, lease) = leased(&server, &db).await;
    refuse_events(&db, "run.completed").await;
    worker.send(done(&lease)).await;
    refused(&db, 1).await;
    let status: String = sqlx::query_scalar("select status from runs where id = $1").bind(RUN).fetch_one(&db).await.unwrap();
    assert_eq!(status, "leased", "the completion is stored and the run has not ended");
    accept_events(&db).await;
    ended_once(&db).await;

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_ending_can_never_be_stored_fails_and_says_why() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let (_worker, sent) = leased(&server, &db).await;
    drop(server);

    let message = done(&sent);
    let lease = fence_lease_ending(&db, RUNTIME, &Fence::of(&message), &message).await.unwrap().expect("the completion is taken");
    for _ in 0..2 {
        give_up(&db, &lease, "the disk is full").await.unwrap();
    }
    let (status, error): (String, String) = sqlx::query_as("select status, error from runs where id = $1").bind(RUN).fetch_one(&db).await.unwrap();
    assert_eq!((status.as_str(), error.as_str()), ("failed", "The run finished, but Autopilot could not store how it ended: the disk is full"));
    let failed: i64 = sqlx::query_scalar("select count(*) from events where run_id = $1 and type = 'run.failed'").bind(RUN).fetch_one(&db).await.unwrap();
    assert_eq!(failed, 1);

    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_managers_turn_is_confirmed_only_once_its_ending_is_stored() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, "insert into projects (id, name, slug) values ('proj_pm', 'Release', 'release')").await;
    execute(&db, "insert into planning_conversations (id, project_id, title, kind) values ('pconv_pm', 'proj_pm', 'Project manager', 'pm')").await;
    seed_claude_account(&db).await;
    let capabilities = json!({
        "protocol": 2, "adapters": ["claude"], "maxConcurrent": 2, "workspaces": ["shared"],
        "harnesses": [{ "id": "claude", "adapter": "claude", "status": "ready" }],
    });
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities).await;
    admit(&server, &mut worker).await;
    share_claude_account(&db).await;
    let send = command("chat.send", json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "text": "Plan the release", "requestKey": "req-plan" }));
    let (status, answer) = server.call("POST", "/api/commands", Some(&send)).await;
    assert_eq!(status, 200, "{answer}");
    let lease = worker.until(Some("lease")).await;

    sqlx::raw_sql(
        "create function refuse_ending() returns trigger language plpgsql as $$ begin raise exception 'the ending is refused'; end $$;
         create trigger refuse_ending before update on chat_turns for each row when (new.status = 'completed') execute function refuse_ending();",
    )
    .execute(&db)
    .await
    .unwrap();
    worker.received.clear();
    worker.send(done(&lease)).await;
    let error = worker.until(Some("error")).await;
    assert!(error["message"].as_str().unwrap().contains("the ending is refused") && error.get("leaseId").is_none(), "the worker is not told to forget it: {error}");
    sqlx::raw_sql("drop function refuse_ending() cascade").execute(&db).await.unwrap();

    for _ in 0..2 {
        worker.send(done(&lease)).await;
        confirmed(&mut worker, &lease).await;
    }
    let replies: i64 = sqlx::query_scalar("select count(*) from events where chat_id = 'pconv_pm' and type = 'agent.message'").fetch_one(&db).await.unwrap();
    assert_eq!(replies, 1, "the answer is in the chat once");

    drop(server);
    db.close().await;
    database.close().await;
}
