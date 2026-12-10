mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{admit, wait_for, with, Worker};
use support::{start, Database};

const DISCOVERY: &str = "autopilot.discovery/agent";

async fn seed(db: &PgPool, repos: &[&str]) {
    let mut statements = vec![
        "insert into projects (id, name, slug, configuration) values ('proj_dt', 'Discovery', 'discovery', '{\"planning\":{\"workerAdapter\":\"scripted\"}}'::jsonb)".to_string(),
        "insert into project_tasks (id, project_id, title, objective, kind, status) values ('ptask_dt', 'proj_dt', 'Search', 'Add search.', 'feature', 'in_progress')".to_string(),
    ];
    statements.extend(repos.iter().enumerate().map(|(index, name)| {
        let remote = if name.starts_with("norepo") { "null".to_string() } else { format!("'https://github.com/acme/{name}.git'") };
        format!("insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values ('repo_{name}', 'proj_dt', '{name}', '/mirrors/{name}.git', {remote}, 'trunk', {index})")
    }));
    for statement in statements {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn queue(db: &PgPool) -> String {
    let queued = autopilot_server::domain::node_turns::enqueue_node_turn(
        db,
        &json!({ "agent": DISCOVERY, "projectId": "proj_dt", "projectTaskId": "ptask_dt", "adapter": "scripted", "title": "Discovery: Search", "objective": "Ticket: ptask_dt\nActor: user\nTrigger: board\n\nAdd search." }),
    )
    .await
    .expect("queued");
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
    queued["id"].as_str().unwrap().to_string()
}

fn fenced(lease: &Value) -> Value {
    json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": DISCOVERY })
}

async fn finish(worker: &mut Worker, lease: &Value, message: Value) {
    worker.send(with(&fenced(lease), message)).await;
}

async fn record(db: &PgPool) -> Value {
    sqlx::query_scalar::<_, Option<Value>>("select discovery from project_tasks where id = 'ptask_dt'").fetch_one(db).await.unwrap().unwrap_or(Value::Null)
}

async fn status(db: &PgPool) -> String {
    sqlx::query_scalar("select status from project_tasks where id = 'ptask_dt'").fetch_one(db).await.unwrap()
}

fn unreadable(repo: &str) -> Value {
    json!({
        "summary": "Could not read it.", "inspected": ["the ticket"], "couldNotInspect": [repo], "risks": [], "questions": [], "touches": [], "proposal": null,
        "gaps": [], "signals": [{ "repoId": format!("repo_{repo}"), "read": "unreadable", "unreadReason": "the checkout was empty", "ci": "unknown", "contracts": "unknown" }],
        "reproduction": null, "options": [],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_discovery_lease_carries_every_repository_checked_out_at_its_default_branch() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app", "web"]).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    let turn = queue(&db).await;
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], json!(turn));
    let repositories = lease["repositories"].as_array().expect("repositories to check out");
    let listed: Vec<(&str, &str, &str)> = repositories.iter().map(|repo| (repo["name"].as_str().unwrap(), repo["branch"].as_str().unwrap(), repo["forge"]["url"].as_str().unwrap())).collect();
    assert_eq!(listed, [("app", "trunk", "https://github.com/acme/app.git"), ("web", "trunk", "https://github.com/acme/web.git")]);
    let objective = lease["task"]["objective"].as_str().unwrap();
    assert!(objective.contains("- app/ is app at trunk") && objective.contains("do not clone or fetch"), "{objective}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_that_cannot_be_provided_blocks_discovery_by_name_and_frees_the_ticket() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app", "norepo"]).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db).await;
    wait_for(&db, "select coalesce(discovery->>'status' = 'blocked', false) from project_tasks where id = 'ptask_dt'").await;
    let found = record(&db).await;
    let summary = found["summary"].as_str().unwrap();
    assert!(summary.starts_with("norepo could not be checked out for discovery"), "{summary}");
    assert!(found["missingAccess"].as_str().unwrap().contains("norepo"), "{found}");
    assert_eq!(found["failed"], json!(false), "a blocked state, not a format error");
    assert_eq!(status(&db).await, "planned", "nothing is working it");

    // The worker can also fail to clone one it was handed.
    sqlx::query("update project_tasks set status = 'in_progress' where id = 'ptask_dt'").execute(&db).await.unwrap();
    sqlx::query("update repos set remote_url = 'https://github.com/acme/gone.git' where id = 'repo_norepo'").execute(&db).await.unwrap();
    queue(&db).await;
    let lease = worker.until(Some("lease")).await;
    sqlx::query("update project_tasks set discovery = null where id = 'ptask_dt'").execute(&db).await.unwrap();
    finish(&mut worker, &lease, json!({ "type": "complete", "status": "failed", "error": "Repository norepo could not be provided: repository not found" })).await;
    wait_for(&db, "select coalesce(discovery->>'status' = 'blocked', false) from project_tasks where id = 'ptask_dt'").await;
    assert!(record(&db).await["summary"].as_str().unwrap().contains("norepo could not be checked out for discovery: repository not found"));
    assert_eq!(status(&db).await, "planned");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_result_is_sent_back_with_its_exact_error_and_then_accepted() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app"]).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db).await;
    let lease = worker.until(Some("lease")).await;
    let bad = json!({ "summary": "x", "inspected": ["app"], "dependencies": ["not an object"], "gaps": [{ "kind": "unknown_repo", "summary": "I do not know the repository" }] });
    finish(&mut worker, &lease, json!({ "type": "complete", "status": "completed", "summary": "done", "output": bad })).await;

    let again = worker.until(Some("lease")).await;
    assert_ne!(again["runId"], lease["runId"], "a correcting turn, not the same one");
    let objective = again["task"]["objective"].as_str().unwrap();
    assert!(objective.contains("A dependency must be an object."), "{objective}");
    assert!(objective.contains("Attempt: 2") && objective.contains("not an object"), "{objective}");
    assert_eq!(status(&db).await, "in_progress", "still being worked, not handed to a person");
    assert!(record(&db).await.is_null() || record(&db).await["failed"] != json!(true));

    finish(&mut worker, &again, json!({ "type": "complete", "status": "completed", "summary": "done", "output": unreadable("app") })).await;
    wait_for(&db, "select coalesce(discovery->>'status' = 'blocked', false) from project_tasks where id = 'ptask_dt'").await;
    let found = record(&db).await;
    assert_eq!(found["failed"], json!(false));
    assert!(found["summary"].as_str().unwrap().contains("app could not be read"), "{found}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_is_still_malformed_after_the_retry_reaches_a_person_in_plain_words() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app"]).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db).await;
    let bad = json!({ "summary": "x", "inspected": ["app"], "touches": [{ "summary": "no repository id" }] });
    let first = worker.until(Some("lease")).await;
    finish(&mut worker, &first, json!({ "type": "complete", "status": "completed", "summary": "done", "output": bad })).await;
    let second = worker.until(Some("lease")).await;
    assert!(second["task"]["objective"].as_str().unwrap().contains("A touch needs a repository id and a summary."));
    finish(&mut worker, &second, json!({ "type": "complete", "status": "completed", "summary": "done", "output": bad })).await;

    wait_for(&db, "select coalesce(discovery->>'status' = 'needs_human', false) from project_tasks where id = 'ptask_dt'").await;
    let found = record(&db).await;
    let summary = found["summary"].as_str().unwrap();
    assert!(summary.contains("even after being asked to correct it") && summary.contains("A touch needs a repository id and a summary."), "{summary}");
    assert_eq!(status(&db).await, "planned", "nothing is working it");
    let turns: i64 = sqlx::query_scalar("select count(*) from node_turns").fetch_one(&db).await.unwrap();
    assert_eq!(turns, 2, "one retry, no more");

    drop(server);
    db.close().await;
    database.close().await;
}
