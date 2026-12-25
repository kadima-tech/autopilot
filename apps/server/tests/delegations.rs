mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::delegation::{command, delegate, finish, investigate, kinds, park, project, told};
use support::worker::{admit, complete, execute, fence, lease_token, next_lease, run_tool, wait_for, with, Worker};
use support::{seed, start, Database};

#[tokio::test(flavor = "multi_thread")]
async fn a_pm_is_told_once_how_each_delegated_ticket_ended() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    delegate(&server, &db, "ptask_a").await;
    let lease = worker.until(Some("lease")).await;
    finish(&mut worker, &lease, "completed", None).await;
    wait_for(&db, "select exists (select 1 from events where type = 'run.completed')").await;
    let reports = told(&db).await;
    assert_eq!(kinds(&reports), ["completed"]);
    assert!(reports[0]["text"].as_str().unwrap().contains("Fix the cart") && reports[0]["text"].as_str().unwrap().contains("The totals add up now."), "{reports:?}");

    worker.received.clear();
    delegate(&server, &db, "ptask_b").await;
    let lease = worker.until(Some("lease")).await;
    finish(&mut worker, &lease, "failed", Some("The tests do not pass")).await;
    wait_for(&db, "select exists (select 1 from events where type = 'run.failed')").await;
    assert_eq!(kinds(&told(&db).await), ["completed", "failed"]);

    worker.received.clear();
    let (_, run) = delegate(&server, &db, "ptask_c").await;
    worker.until(Some("lease")).await;
    park(&db, &run).await;
    assert_eq!(kinds(&told(&db).await), ["completed", "failed", "blocked"]);

    let (_, run) = delegate(&server, &db, "ptask_d").await;
    let (status, answer) = command(&server, "run.cancel", json!({ "runId": run })).await;
    assert_eq!(status, 200, "{answer}");
    wait_for(&db, "select exists (select 1 from events where type = 'run.cancelled')").await;
    assert_eq!(kinds(&told(&db).await), ["completed", "failed", "blocked", "cancelled"]);

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ending_and_its_report_land_together_or_not_at_all() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    let (_, run) = investigate(&server, &db, "Is the queue backed up?").await;
    execute(&db, "create function refuse() returns trigger language plpgsql as $$ begin raise exception 'the server stopped here'; end $$").await;
    execute(&db, "create trigger stop_here before update of status on agent_exchanges for each row execute function refuse()").await;

    let (status, answer) = command(&server, "run.cancel", json!({ "runId": run })).await;
    assert_ne!(status, 200, "the run cannot end without its answer: {answer}");
    let ended: i64 = sqlx::query_scalar("select count(*) from events where type = 'run.cancelled'").fetch_one(&db).await.unwrap();
    assert_eq!(ended, 0, "no ending is recorded that nobody hears about");

    execute(&db, "drop trigger stop_here on agent_exchanges").await;
    let (status, answer) = command(&server, "run.cancel", json!({ "runId": run })).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(told(&db).await.len(), 1, "the answer is there the moment the run is over");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_investigation_answers_that_it_is_parked() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    let (_, run) = investigate(&server, &db, "Is the queue backed up?").await;
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], run.as_str());
    park(&db, &run).await;
    let answers = told(&db).await;
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["ok"], false, "{answers:?}");

    let (status, answer) = command(&server, "task.retry", json!({ "runId": run })).await;
    assert_eq!(status, 200, "{answer}");
    let lease = next_lease(&mut worker).await;
    assert_eq!(lease["runId"], run.as_str(), "a parked run resumes as itself");
    worker.send(with(&fence(&lease), json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "The queue is empty.", "final": true } } }))).await;
    complete(&mut worker, &lease).await;
    wait_for(&db, "select exists (select 1 from events where type = 'run.completed')").await;
    let answers = told(&db).await;
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(answers[1]["text"].as_str().unwrap().contains("The queue is empty."), "{answers:?}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delegation_sent_twice_starts_one_run() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    delegate(&server, &db, "ptask_a").await;
    let lease = worker.until(Some("lease")).await;

    let work = json!({ "title": "Write the docs", "objective": "Document the cart" });
    let first = run_tool(&server, lease_token(&lease), "delegate", work.clone()).await.unwrap();
    let again = run_tool(&server, lease_token(&lease), "delegate", work).await.unwrap();
    assert_eq!(first["runId"], again["runId"], "a retried call is the same delegation");
    let other = run_tool(&server, lease_token(&lease), "delegate", json!({ "title": "Write the docs", "objective": "Document the login" })).await.unwrap();
    assert_ne!(first["runId"], other["runId"]);

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_settles_the_actions_it_interrupted() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    delegate(&server, &db, "ptask_a").await;
    drop(server);
    execute(&db, "update planning_actions set status = 'applying', result = null").await;
    seed(
        &db,
        &["insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason, status, project_task_id) values
             ('paction_lost', 'pconv_del', 'pturn_del', 'lost', '{\"kind\":\"delegate\",\"taskId\":\"ptask_b\",\"objective\":\"Do it\"}', 'It is next', 'applying', 'ptask_b')"],
    )
    .await;

    let server = start(&database.data_dir(), &database.url).await;
    let statuses: Vec<(String, String)> = sqlx::query_as("select project_task_id, status from planning_actions order by project_task_id").fetch_all(&db).await.unwrap();
    assert_eq!(statuses, [("ptask_a".into(), "applied".into()), ("ptask_b".into(), "failed".into())]);
    let told: Value = sqlx::query_scalar("select payload from events where chat_id = 'pconv_del' and type = 'action.result' and payload->>'actionId' = 'paction_lost'").fetch_one(&db).await.unwrap();
    assert_eq!(told["ok"], false, "{told}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_report_survives_an_interrupted_lease_and_two_restarts() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    let (_, run) = delegate(&server, &db, "ptask_a").await;
    worker.until(Some("lease")).await;
    execute(&db, "update leases set expires_at = now() - interval '1 minute' where status = 'active'").await;
    let lease = next_lease(&mut worker).await;
    assert_eq!(lease["runId"], run.as_str(), "the run is recovered");
    drop(server);
    worker.until(None).await;

    let server = start(&database.data_dir(), &database.url).await;
    let mut worker = Worker::connect(&server).await;
    worker.hello_listing("inc_dispatch", Some(&[&run]), Some(&[lease["leaseId"].as_str().unwrap()])).await;
    worker.until(Some("hello.ok")).await;
    assert!(told(&db).await.is_empty(), "an interruption is not an ending");
    complete(&mut worker, &lease).await;
    wait_for(&db, "select exists (select 1 from events where type = 'run.completed')").await;
    complete(&mut worker, &lease).await;
    drop(server);
    let server = start(&database.data_dir(), &database.url).await;
    assert_eq!(kinds(&told(&db).await), ["completed"]);

    drop(server);
    db.close().await;
    database.close().await;
}

fn endings(delegation: &Value) -> Vec<(i64, &str, bool)> {
    delegation["reports"].as_array().unwrap().iter().map(|report| (report["episode"].as_i64().unwrap(), report["outcome"].as_str().unwrap(), report["superseded"] == true)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_reads_how_the_work_it_delegated_ended() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    delegate(&server, &db, "ptask_a").await;
    let lease = worker.until(Some("lease")).await;
    let token = lease_token(&lease);

    let work = json!({ "title": "Write the docs", "objective": "Document the cart" });
    let made = run_tool(&server, token, "delegate", work.clone()).await.unwrap();
    let reports = async || run_tool(&server, token, "list_reports", json!({})).await.unwrap()["delegations"].clone();
    let listed = reports().await;
    assert_eq!((listed.as_array().unwrap().len(), &listed[0]["id"], &listed[0]["open"]), (1, &made["delegationId"], &json!(true)), "{listed}");
    assert_eq!((&listed[0]["branch"], &listed[0]["delegator"]["kind"]), (&made["branch"], &json!("workstream")));

    let (status, answer) = command(&server, "run.cancel", json!({ "runId": made["runId"] })).await;
    assert_eq!(status, 200, "{answer}");
    let ended = reports().await;
    assert_eq!((endings(&ended[0]), &ended[0]["open"]), (vec![(1, "cancelled", false)], &json!(false)), "{ended}");

    let again = run_tool(&server, token, "delegate", work).await.unwrap();
    assert_eq!((again["duplicate"].as_bool(), again["runId"] == made["runId"]), (Some(false), false), "work that ended can be delegated again: {again}");

    let (status, answer) = command(&server, "task.retry", json!({ "runId": made["runId"] })).await;
    assert_eq!(status, 200, "{answer}");
    let (status, all) = server.call("GET", "/api/projects/proj_del/delegations", None).await;
    assert_eq!(status, 200, "{all}");
    let resumed = all["delegations"].as_array().unwrap().iter().find(|delegation| delegation["id"] == made["delegationId"]).unwrap();
    assert_eq!((endings(resumed), &resumed["open"]), (vec![(1, "cancelled", true)], &json!(true)), "{resumed}");
    assert_eq!(all["delegations"].as_array().unwrap().len(), 3);
    assert_eq!(server.call("GET", "/api/projects/nope/delegations", None).await.0, 404);
    assert!(told(&db).await.is_empty(), "the project manager did not delegate these");

    drop(server);
    db.close().await;
    database.close().await;
}

/// A ticket its discovery still holds: delegated, with no run yet.
async fn hold(db: &PgPool, ticket: &str, discovery: &str) {
    seed(
        db,
        &[
            &format!("insert into delegations (id, request_key, project_id, title, asker_kind, asker_id, asker_surface, asker_chat_id, ticket_id) values ('dlg_{ticket}', '{ticket}', 'proj_del', 'Held', 'chat', 'pconv_del', 'planning', 'pconv_del', '{ticket}')"),
            &format!("update project_tasks set status = 'in_progress', discovery = '{discovery}' where id = '{ticket}'"),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_never_got_a_run_is_reported_and_taken_up_by_the_next_start() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    drop(server);
    hold(&db, "ptask_a", r#"{"status":"discovering","summary":"Reading the code","updatedAt":"2099-01-01T00:00:00.000Z"}"#).await;
    hold(&db, "ptask_b", r#"{"status":"ready","summary":"Ready"}"#).await;

    let server = start(&database.data_dir(), &database.url).await;
    let open: Vec<String> = sqlx::query_scalar("select id from delegations where ended_at is null").fetch_all(&db).await.unwrap();
    assert_eq!(open, ["dlg_ptask_a"], "discovery still has the first; nothing would start the second");
    assert_eq!(kinds(&told(&db).await), ["blocked"]);

    execute(&db, "update project_tasks set discovery = discovery || '{\"updatedAt\":\"2026-01-01T00:00:00.000Z\"}' where id = 'ptask_a'").await;
    autopilot_server::plugins::discovery::settle_stopped(&db, Some("ptask_a"), 0.0).await.unwrap();
    let reports = told(&db).await;
    assert_eq!(kinds(&reports), ["blocked", "blocked"]);
    assert!(reports[1]["text"].as_str().unwrap().contains("Start the ticket again"), "{reports:?}");

    let (status, answer) = command(&server, "task.create", json!({ "projectId": "proj_del", "projectTaskId": "ptask_b", "title": "Held", "objective": "Do it", "adapter": "scripted" })).await;
    assert_eq!((status, &answer["ok"]), (200, &json!(true)), "{answer}");
    let (run, episode, open): (String, i32, bool) = sqlx::query_as("select run_id, episode, ended_at is null from delegations where id = 'dlg_ptask_b'").fetch_one(&db).await.unwrap();
    assert_eq!((json!(run), episode, open), (answer["result"]["runId"].clone(), 2, true));

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn steering_a_run_is_not_an_ending() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    let (workstream, first) = delegate(&server, &db, "ptask_a").await;
    let lease = worker.until(Some("lease")).await;
    let event = json!({ "type": "event", "event": { "type": "run.progress", "payload": { "message": "Working" } } });
    worker.send(with(&fence(&lease), event)).await;
    wait_for(&db, "select exists (select 1 from events where type = 'run.progress')").await;
    let (status, answer) = command(&server, "workstream.message", json!({ "workstreamId": workstream, "text": "Use the new totals", "interrupt": true })).await;
    assert_eq!(status, 200, "{answer}");
    worker.received.clear();
    finish(&mut worker, &lease, "cancelled", None).await;
    let next = worker.until(Some("lease")).await;
    assert_ne!(next["runId"], first.as_str());
    assert!(told(&db).await.is_empty(), "the work goes on: {:?}", told(&db).await);
    finish(&mut worker, &next, "completed", None).await;
    wait_for(&db, "select exists (select 1 from events where type = 'run.completed')").await;
    assert_eq!(kinds(&told(&db).await), ["completed"]);

    drop(server);
    db.close().await;
    database.close().await;
}
