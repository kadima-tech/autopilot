mod support;

use std::time::{Duration, Instant};

use autopilot_server::domain::signals::hand_to;
use autopilot_server::domain::store::append_workstream;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::wait_for;
use support::{start_with, Database};

const ENV: &[(&str, &str)] = &[("AUTOPILOT_SIGNAL_POLL_MS", "100"), ("AUTOPILOT_CHANGE_SYNC_MS", "0")];
const REVIEW_AGENT: &str = "autopilot.review/agent";
const DEBT_AGENT: &str = "autopilot.tech-debt/post-merge";

async fn seed_project(db: &PgPool, project: &str) {
    sqlx::query("insert into projects (id, name, slug) values ($1, $1, $1)").bind(project).execute(db).await.unwrap();
}

async fn workstream(db: &PgPool, project: &str, id: &str, kind: &str) {
    sqlx::query("insert into workstreams (id, project_id, title, branch, kind, pr_url, pr_number) values ($1, $2, $1, $1, $3, $4, 7)")
        .bind(id)
        .bind(project)
        .bind(kind)
        .bind((kind == "work").then(|| format!("https://example.com/acme/api/pull/{id}")))
        .execute(db)
        .await
        .unwrap();
}

async fn append(db: &PgPool, id: &str, events: &[(&str, Value)], actor: &str) {
    let mut tx = db.begin().await.unwrap();
    append_workstream(&mut tx, id, events, actor).await.unwrap();
    tx.commit().await.unwrap();
}

async fn ready_work(db: &PgPool, project: &str, id: &str) {
    workstream(db, project, id, "work").await;
    append(db, id, &[("run.queued", json!({ "runId": format!("run_{id}"), "taskId": "t", "adapter": "scripted", "model": "" })), ("run.completed", json!({ "runId": format!("run_{id}") }))], "worker").await;
    append(db, id, &[("change.observed", json!({ "status": { "number": 7, "url": "u", "state": "open", "merged": false } }))], "system").await;
}

fn merged() -> (&'static str, Value) {
    ("change.observed", json!({ "status": { "number": 7, "url": "u", "state": "closed", "merged": true, "mergeCommitSha": "abc" } }))
}

async fn step(db: &PgPool, project: &str, work: &str, id: &str, kind: &str, agent: &str, status: &str) -> String {
    workstream(db, project, id, kind).await;
    let turn = format!("nturn_{id}");
    sqlx::query("insert into node_turns (id, project_id, agent, workstream_id, step_workstream_id, status, adapter, title) values ($1, $2, $3, $4, $5, $6, 'scripted', $5)")
        .bind(&turn)
        .bind(project)
        .bind(agent)
        .bind(work)
        .bind(id)
        .bind(status)
        .execute(db)
        .await
        .unwrap();
    let step_status = if status == "queued" { "queued" } else { "running" };
    append(db, id, &[("step.status", json!({ "turnId": turn, "status": step_status, "message": "started" }))], "workflow").await;
    turn
}

async fn row(db: &PgPool, id: &str) -> (String, bool) {
    sqlx::query_as("select status, archived from workstreams where id = $1").bind(id).fetch_one(db).await.unwrap()
}

async fn turn_status(db: &PgPool, id: &str) -> String {
    sqlx::query_scalar("select status from node_turns where id = $1").bind(id).fetch_one(db).await.unwrap()
}

async fn signals(db: &PgPool, workstream: &str) -> Vec<(String, String, bool)> {
    sqlx::query_as("select kind, actor_id, delivered_at is not null from signals where workstream_id = $1 order by seq").bind(workstream).fetch_all(db).await.unwrap()
}

async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check().await {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_archives_its_work_at_once_cancels_its_review_and_keeps_tech_debt_working() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, ENV).await;
    let db = database.pool().await;
    seed_project(&db, "proj_sig").await;

    ready_work(&db, "proj_sig", "ws_merge").await;
    assert_eq!(row(&db, "ws_merge").await, ("ready_to_merge".into(), false));
    let review = step(&db, "proj_sig", "ws_merge", "ws_review", "review", REVIEW_AGENT, "running").await;
    let debt = step(&db, "proj_sig", "ws_merge", "ws_debt", "debt", DEBT_AGENT, "running").await;
    append(&db, "ws_merge", &[merged()], "user").await;
    assert_eq!(row(&db, "ws_merge").await, ("ready_to_merge".into(), true), "archived the moment the merge is recorded, before integration");
    let reasons: Vec<Value> = sqlx::query_scalar("select payload->'reason' from events where workstream_id = 'ws_merge' and type = 'workstream.archived'").fetch_all(&db).await.unwrap();
    assert_eq!(reasons, vec![json!("finished: merged")]);

    eventually("the merge signal is delivered", || async { signals(&db, "ws_merge").await.iter().all(|signal| signal.2) }).await;
    assert_eq!(signals(&db, "ws_merge").await, vec![("signal.pr.merged".to_string(), "user".to_string(), true)]);

    eventually("the review turn is cancelled", || async { turn_status(&db, &review).await == "cancelled" }).await;
    let error: Option<String> = sqlx::query_scalar("select error from node_turns where id = $1").bind(&review).fetch_one(&db).await.unwrap();
    assert_eq!(error.as_deref(), Some("The change request was merged, so it needs no review."));
    eventually("the review step is archived", || async { row(&db, "ws_review").await == ("cancelled".into(), true) }).await;

    assert_eq!(turn_status(&db, &debt).await, "running");
    assert_eq!(row(&db, "ws_debt").await, ("running".into(), false));

    append(&db, "ws_merge", &[("workstream.integrated", json!({ "branch": "main", "sha": "abc" }))], "provider-sync").await;
    assert_eq!(row(&db, "ws_merge").await, ("done".into(), true));
    assert_eq!(signals(&db, "ws_merge").await.len(), 1, "a later reading of the same merge is not a new signal");

    workstream(&db, "proj_sig", "ws_live", "work").await;
    append(&db, "ws_live", &[("run.queued", json!({ "runId": "run_live", "taskId": "t", "adapter": "scripted", "model": "" })), ("run.started", json!({ "runId": "run_live", "adapter": "scripted", "model": "" }))], "worker").await;
    append(&db, "ws_live", &[merged()], "user").await;
    assert_eq!(row(&db, "ws_live").await, ("running".into(), false));
    append(&db, "ws_merge", &[("workstream.unarchived", json!({ "reason": "restored by user" }))], "user").await;
    assert_eq!(row(&db, "ws_merge").await, ("done".into(), false));

    ready_work(&db, "proj_sig", "ws_close").await;
    let closed_review = step(&db, "proj_sig", "ws_close", "ws_close_review", "review", REVIEW_AGENT, "queued").await;
    append(&db, "ws_close", &[("change.observed", json!({ "status": { "number": 7, "url": "u", "state": "closed", "merged": false } }))], "user").await;
    eventually("the closed change's review is cancelled", || async { turn_status(&db, &closed_review).await == "cancelled" }).await;
    assert_eq!(signals(&db, "ws_close").await.first().map(|signal| signal.0.clone()), Some("signal.pr.closed".to_string()));
    assert!(row(&db, "ws_close").await.1, "a closed change with nothing open is archived");

    let (status, moved) = server
        .call("POST", "/api/commands", Some(&json!({ "type": "projectTask.create", "payload": { "projectId": "proj_sig", "title": "Move me", "status": "backlog" } })))
        .await;
    assert_eq!(status, 200, "{moved}");
    let task = moved["result"]["taskId"].as_str().expect("a ticket").to_string();
    let (status, answer) = server.call("POST", "/api/commands", Some(&json!({ "type": "projectTask.update", "payload": { "taskId": task, "status": "planned" } }))).await;
    assert_eq!(status, 200, "{answer}");
    let moved: Vec<(String, Value)> = sqlx::query_as("select kind, payload from signals where task_id = $1").bind(&task).fetch_all(&db).await.unwrap();
    assert_eq!(moved, vec![("signal.ticket.moved".to_string(), json!({ "from": "backlog", "to": "planned" }))]);

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signal_that_could_not_be_handled_is_handled_later_and_holds_up_no_other() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, ENV).await;
    let db = database.pool().await;
    seed_project(&db, "proj_sig").await;
    let mut reviews = Vec::new();
    for id in ["ws_first", "ws_second"] {
        ready_work(&db, "proj_sig", id).await;
        reviews.push(step(&db, "proj_sig", id, &format!("{id}_review"), "review", REVIEW_AGENT, "running").await);
    }
    sqlx::raw_sql(
        "create sequence refused;
         create function refuse_cancel() returns trigger language plpgsql as $$ begin perform nextval('refused'); raise exception 'the review cannot be cancelled'; end $$;
         create trigger refuse_cancel before update on node_turns for each row when (new.id = 'nturn_ws_first_review' and new.status = 'cancelled') execute function refuse_cancel();",
    )
    .execute(&db)
    .await
    .unwrap();
    append(&db, "ws_first", &[merged()], "user").await;
    append(&db, "ws_second", &[merged()], "user").await;
    wait_for(&db, "select is_called from refused").await;
    eventually("the second change's review is cancelled", || async { turn_status(&db, &reviews[1]).await == "cancelled" }).await;
    assert_eq!(turn_status(&db, &reviews[0]).await, "running");
    assert!(!signals(&db, "ws_first").await[0].2, "a signal that was not handled is not delivered");

    sqlx::raw_sql("drop function refuse_cancel() cascade").execute(&db).await.unwrap();
    eventually("the first change's review is cancelled", || async { turn_status(&db, &reviews[0]).await == "cancelled" }).await;
    eventually("both signals are delivered", || async { signals(&db, "ws_first").await[0].2 && signals(&db, "ws_second").await[0].2 }).await;

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signal_is_handed_again_only_to_the_receivers_that_failed() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, ENV).await;
    let db = database.pool().await;
    let seq: i64 = sqlx::query_scalar("insert into signals (kind, delivered_at) values ('signal.pr.merged', now()) returning seq").fetch_one(&db).await.unwrap();
    let receivers = ["qa/node", "docs/node", "other/node"].map(String::from);
    let calls = std::sync::Mutex::new(Vec::new());
    let hand = |failing: &'static str| {
        let calls = &calls;
        move |receiver: String| async move {
            calls.lock().unwrap().push(receiver.clone());
            anyhow::ensure!(receiver != failing, "{receiver} crashed");
            Ok(receiver != "other/node")
        }
    };
    let failed = hand_to(&db, seq, &receivers, hand("qa/node")).await.unwrap_err();
    assert_eq!(failed.to_string(), "qa/node crashed");
    let mut handled = hand_to(&db, seq, &receivers, hand("")).await.unwrap();
    handled.sort();
    assert_eq!(handled, ["docs/node", "qa/node"]);
    assert_eq!(*calls.lock().unwrap(), ["qa/node", "docs/node", "other/node", "qa/node", "other/node"]);

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_work_left_in_the_live_list_from_before_signals_is_archived_at_boot() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, ENV).await;
    let db = database.pool().await;
    seed_project(&db, "proj_old").await;
    for id in ["ws_old_merged", "ws_old_open"] {
        workstream(&db, "proj_old", id, "work").await;
    }
    let merged_status = json!({ "number": 7, "url": "u", "state": "closed", "merged": true });
    sqlx::query("update workstreams set status = 'ready_to_merge', pr_status = $1 where id = 'ws_old_merged'").bind(&merged_status).execute(&db).await.unwrap();
    sqlx::query("update workstreams set status = 'ready_to_merge' where id = 'ws_old_open'").execute(&db).await.unwrap();
    for (id, events) in [
        ("ws_old_merged", vec![("run.queued", json!({ "runId": "run_m", "taskId": "t" })), ("run.completed", json!({ "runId": "run_m" })), ("change.observed", json!({ "status": merged_status }))]),
        ("ws_old_open", vec![("run.queued", json!({ "runId": "run_o", "taskId": "t" })), ("run.completed", json!({ "runId": "run_o" }))]),
    ] {
        for (kind, payload) in events {
            sqlx::query("insert into events (workstream_id, type, payload, actor_id, chat_surface, chat_id) values ($1, $2, $3, 'system', 'workstream', $1)")
                .bind(id)
                .bind(kind)
                .bind(payload)
                .execute(&db)
                .await
                .unwrap();
        }
    }
    workstream(&db, "proj_old", "ws_old_review", "review").await;
    sqlx::query("insert into node_turns (id, project_id, agent, workstream_id, step_workstream_id, status, adapter, title) values ('nturn_old', 'proj_old', $1, 'ws_old_merged', 'ws_old_review', 'queued', 'scripted', 'Review')")
        .bind(REVIEW_AGENT)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(row(&db, "ws_old_merged").await, ("ready_to_merge".into(), false));
    drop(server);

    let server = start_with(&database.data_dir(), &database.url, ENV).await;
    eventually("the merged work is archived", || async { row(&db, "ws_old_merged").await.1 }).await;
    eventually("its waiting review is cancelled", || async { turn_status(&db, "nturn_old").await == "cancelled" }).await;
    eventually("the review step is archived", || async { row(&db, "ws_old_review").await.1 }).await;
    assert_eq!(row(&db, "ws_old_open").await, ("ready_to_merge".into(), false), "unmerged work the user still has to merge stays");
    assert!(signals(&db, "ws_old_merged").await.is_empty(), "the cleanup tells no plugin about an old merge");

    drop(server);
    db.close().await;
    database.close().await;
}
