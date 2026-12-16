mod support;

use std::sync::Arc;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::{lock_waiters, start, Database, Server};

async fn run(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

fn discovering_workflow() -> Value {
    json!({
        "version": 1, "name": "With discovery", "entry": "planning",
        "nodes": [
            { "id": "planning", "title": "Planning", "plugin": "autopilot.planning", "view": "autopilot.planning/view", "agent": "autopilot.planning/pm", "order": 0, "lead": true },
            { "id": "engineering", "title": "Engineering", "plugin": "autopilot.engineering", "view": "autopilot.engineering/view", "agent": "autopilot.engineering/agent", "order": 1 },
            { "id": "discovery", "title": "Discovery", "plugin": "autopilot.discovery", "agent": "autopilot.discovery/agent", "order": 2 },
        ],
        "links": [
            { "from": "planning", "to": "discovery", "trigger": "ticket.ready" },
            { "from": "discovery", "to": "engineering", "trigger": "ticket.ready" },
        ],
    })
}

async fn seed(db: &PgPool) {
    let discovering = json!({ "planning": { "workerAdapter": "scripted" }, "workflow": discovering_workflow() });
    sqlx::query("insert into projects (id, name, slug, configuration) values ('proj_plain', 'Plain', 'plain', $1::jsonb), ('proj_disc', 'Discovering', 'discovering', $2::jsonb)")
        .bind(json!({ "planning": { "workerAdapter": "scripted" } }).to_string())
        .bind(discovering.to_string())
        .execute(db)
        .await
        .unwrap();
    run(
        db,
        &[
            "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
               ('repo_plain', 'proj_plain', 'web', '/mirrors/plain.git', 'https://github.com/acme/plain.git', 'main', 0),
               ('repo_disc', 'proj_disc', 'web', '/mirrors/disc.git', 'https://github.com/acme/disc.git', 'main', 0)",
            "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values
               ('ptask_plain', 'proj_plain', 'Add search', 'Search the notes.', 'planned', 0, 'feature'),
               ('ptask_disc', 'proj_disc', 'Move webhooks', 'Deliver through the queue.', 'planned', 0, 'feature')",
        ],
    )
    .await;
}

async fn command(server: &Server, kind: &str, payload: Value) -> Value {
    let (status, answer) = server.call("POST", "/api/commands", Some(&json!({ "type": kind, "payload": payload }))).await;
    assert_eq!(status, 200, "{kind}: {answer}");
    assert_eq!(answer["ok"], true, "{kind}: {answer}");
    answer["result"].clone()
}

async fn count(db: &PgPool, sql: &str, id: &str) -> i64 {
    sqlx::query_scalar(sql).bind(id).fetch_one(db).await.unwrap()
}

async fn discovery_turns(db: &PgPool, task_id: &str) -> i64 {
    count(db, "select count(*) from node_turns where agent = 'autopilot.discovery/agent' and project_task_id = $1", task_id).await
}

async fn workstreams(db: &PgPool, task_id: &str) -> i64 {
    count(db, "select count(*) from workstreams where project_task_id = $1", task_id).await
}

#[tokio::test(flavor = "multi_thread")]
async fn every_ticket_start_goes_through_the_projects_workflow() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let plain = command(&server, "task.create", json!({ "projectId": "proj_plain", "projectTaskId": "ptask_plain", "title": "Add search", "adapter": "scripted" })).await;
    assert_eq!((plain["started"].as_bool(), plain["startState"].as_str(), plain["projectTaskId"].as_str()), (Some(true), Some("started"), Some("ptask_plain")), "{plain}");
    assert!(plain["workstreamId"].as_str().is_some_and(|id| !id.is_empty()), "{plain}");
    assert_eq!(workstreams(&db, "ptask_plain").await, 1);
    assert_eq!(discovery_turns(&db, "ptask_plain").await, 0);

    let held = command(&server, "task.create", json!({ "projectId": "proj_disc", "projectTaskId": "ptask_disc", "title": "Move webhooks", "adapter": "scripted" })).await;
    assert_eq!((held["started"].as_bool(), held["startState"].as_str()), (Some(false), Some("workflow")), "{held}");
    assert!(held["startMessage"].as_str().unwrap().contains("Discovery is inspecting"), "{held}");
    assert_eq!(discovery_turns(&db, "ptask_disc").await, 1, "the Discovery node ran for the delegated ticket");
    assert_eq!(workstreams(&db, "ptask_disc").await, 0);
    let (status, last): (String, Value) = sqlx::query_as("select status, sync_state->'lastStart' from project_tasks where id = 'ptask_disc'").fetch_one(&db).await.unwrap();
    assert_eq!(status, "in_progress");
    assert_eq!(last["trigger"], "start");

    let opened = command(&server, "task.create", json!({ "projectId": "proj_plain", "title": "Export notes", "objective": "As CSV.", "adapter": "scripted", "ticket": true })).await;
    let ticket = opened["projectTaskId"].as_str().expect("the ticket it opened").to_string();
    let (title, objective): (String, String) = sqlx::query_as("select title, objective from project_tasks where id = $1").bind(&ticket).fetch_one(&db).await.unwrap();
    assert_eq!((title.as_str(), objective.as_str()), ("Export notes", "As CSV."));
    assert_eq!((opened["startState"].as_str(), workstreams(&db, &ticket).await), (Some("started"), 1), "{opened}");

    let judged = command(&server, "task.create", json!({ "projectId": "proj_disc", "title": "Retry webhooks", "adapter": "scripted", "ticket": true })).await;
    let ticket = judged["projectTaskId"].as_str().expect("the ticket it opened").to_string();
    assert_eq!(judged["startState"], "workflow", "{judged}");
    assert_eq!((discovery_turns(&db, &ticket).await, workstreams(&db, &ticket).await), (1, 0));

    let loose = command(&server, "task.create", json!({ "projectId": "proj_disc", "title": "Look around", "adapter": "scripted" })).await;
    assert!(loose["workstreamId"].as_str().is_some() && loose.get("projectTaskId").is_none_or(Value::is_null), "{loose}");

    drop(server);
    db.close().await;
    database.close().await;
}

/// `OneDiscoveryAtATime` in `verification/ticket-start`.
#[tokio::test(flavor = "multi_thread")]
async fn starting_a_ticket_again_while_discovery_judges_it_queues_no_second_turn() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let start_it = json!({ "projectId": "proj_disc", "projectTaskId": "ptask_disc", "title": "Move webhooks", "adapter": "scripted" });
    let first = command(&server, "task.create", start_it.clone()).await;
    assert_eq!(first["startState"], "workflow", "{first}");
    let again = command(&server, "task.create", start_it).await;
    assert_eq!(again["startState"], "workflow", "{again}");
    assert_eq!(discovery_turns(&db, "ptask_disc").await, 1, "the second start waits on the first discovery");
}

/// `CancelledTicketGetsNoWorker` in `verification/ticket-start`.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_racing_a_cancel_starts_no_worker() {
    let Some(database) = Database::open().await else { return };
    let server = Arc::new(start(&database.data_dir(), &database.url).await);
    let db = database.pool().await;
    seed(&db).await;

    let mut held = db.begin().await.unwrap();
    sqlx::query("select id from project_tasks where id = 'ptask_plain' for update").execute(&mut *held).await.unwrap();
    let starting = {
        let server = server.clone();
        let body = json!({ "type": "task.create", "payload": { "projectId": "proj_plain", "projectTaskId": "ptask_plain", "title": "Add search", "adapter": "scripted" } });
        tokio::spawn(async move { server.call("POST", "/api/commands", Some(&body)).await })
    };
    lock_waiters(&db, "project_tasks", 1).await;
    sqlx::query("update project_tasks set status = 'cancelled' where id = 'ptask_plain'").execute(&mut *held).await.unwrap();
    held.commit().await.unwrap();
    let answer = starting.await.unwrap();

    let status: String = sqlx::query_scalar("select status from project_tasks where id = 'ptask_plain'").fetch_one(&db).await.unwrap();
    assert_eq!((status.as_str(), workstreams(&db, "ptask_plain").await), ("cancelled", 0), "{answer:?}");
}
