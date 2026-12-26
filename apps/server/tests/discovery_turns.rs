mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{admit, lease_token, run_tool, tool_names, wait_for, with, Worker};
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
    assert!(objective.contains("- app/ is app at trunk") && objective.contains("are current: read the code from them"), "{objective}");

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

async fn approve(server: &support::Server, token: &str, command: &str) -> Value {
    let body = json!({ "tool": "Bash", "input": { "command": command } });
    let (status, answer) = server.call_with("POST", "/api/agent/tools/approval", Some(&body), &[("authorization", &format!("Bearer {token}"))]).await;
    assert_eq!(status, 200, "{answer}");
    answer["result"].clone()
}

async fn next_discovery_lease(worker: &mut Worker) -> Value {
    loop {
        let lease = worker.until(Some("lease")).await;
        if lease["runId"].as_str().is_some_and(|id| id.starts_with("nturn")) {
            return lease;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_discovery_turn_runs_with_full_access_unless_the_project_opted_into_guardrails() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app"]).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db).await;
    let lease = worker.until(Some("lease")).await;
    assert!(lease["tools"]["approvalUrl"].is_null(), "no approval hook by default: {}", lease["tools"]);

    let token = lease_token(&lease);
    assert_eq!(tool_names(&server, token).await, ["update_steps", "report_update"]);
    let plan = run_tool(&server, token, "update_steps", json!({ "steps": [{ "name": "Read app", "state": "running" }] })).await.unwrap();
    let step: String = sqlx::query_scalar("select step_workstream_id from node_turns where id = $1").bind(lease["runId"].as_str()).fetch_one(&db).await.unwrap();
    let (_, shown) = server.call("GET", &format!("/api/workstreams/{step}"), None).await;
    assert_eq!((&shown["steps"], &shown["liveStep"]), (&plan["steps"], &plan["steps"][0]), "{shown}");
    let sent = run_tool(&server, token, "report_update", json!({ "text": "The search index is missing." })).await.unwrap();
    let heard: (String, Option<String>) = sqlx::query_as("select c.kind, u.run_id from agent_updates u join planning_conversations c on c.id = u.chat_id where u.id = $1").bind(sent["updateId"].as_str()).fetch_one(&db).await.unwrap();
    assert_eq!(heard, ("pm".to_string(), lease["runId"].as_str().map(str::to_owned)), "the project's PM hears of work nobody delegated");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn under_guardrails_a_discovery_turn_reads_github_and_the_control_plane_and_writes_nothing() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app"]).await;
    sqlx::query("update projects set configuration = configuration || '{\"guardrails\":true}'::jsonb where id = 'proj_dt'").execute(&db).await.unwrap();
    sqlx::query("update projects set configuration = configuration || '{\"playbook\":{\"test\":\"cargo test --workspace\"}}'::jsonb where id = 'proj_dt'").execute(&db).await.unwrap();
    sqlx::query("update project_tasks set discovery = '{\"status\":\"blocked\",\"summary\":\"Needed CI.\",\"couldNotInspect\":[\"CI on main\"]}'::jsonb where id = 'ptask_dt'").execute(&db).await.unwrap();
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db).await;
    let lease = worker.until(Some("lease")).await;
    let token = lease["tools"]["token"].as_str().expect("a discovery turn asks before each tool call with its own token");
    assert!(lease["tools"]["approvalUrl"].as_str().unwrap().ends_with("/api/agent/tools/approval"));
    for read in [
        "gh run list --branch trunk",
        "gh pr view 12 --json state",
        "gh issue list",
        "git log --oneline -5",
        "cargo test -p app -p app-server 2>&1 | tee /tmp/test.log",
        "lsof -nP -iTCP:3055 -sTCP:LISTEN",
        "sed -n '1,40p' README.md",
        "PORT=3055 DATA_DIR=.data-preview/discovery pnpm dev > /tmp/dev.log 2>&1 &",
    ] {
        assert_eq!(approve(&server, token, read).await["decision"], "allow", "{read} runs");
    }
    for write in ["gh pr comment 12 -b hi", "gh issue close 3", "git commit -am x"] {
        let refused = approve(&server, token, write).await;
        assert_eq!(refused["decision"], "deny", "{write} writes");
        assert!(refused["message"].as_str().unwrap().contains("restricted operation `read-only-run-writes`"), "the refusal names its rule: {refused}");
    }
    assert_eq!(approve(&server, token, &format!("git {} origin HEAD", "push")).await["decision"], "deny", "the platform pushes");

    let state = autopilot_server::plugins::discovery_context::project_state(&db, "proj_dt", "ptask_dt").await.unwrap();
    assert!(state.contains("cargo test --workspace"), "the playbook: {state}");
    assert!(state.contains("Status: in_progress") && state.contains("Earlier discovery: blocked") && state.contains("CI on main"), "this ticket: {state}");
    assert!(state.contains("### Open workstreams") && state.contains("### Computers"), "{state}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fact_only_a_computer_shows_is_investigated_and_discovery_runs_again_with_the_report() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app"]).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db).await;
    let lease = worker.until(Some("lease")).await;
    let mut output = unreadable("app");
    output["couldNotInspect"] = json!([]);
    output["signals"] = json!([{ "repoId": "repo_app", "read": "read", "ci": "green", "contracts": "none" }]);
    output["investigations"] = json!([{ "question": "Does the worker machine have Docker and allow loopback TCP?", "scope": "the Mac Studio" }]);
    finish(&mut worker, &lease, json!({ "type": "complete", "status": "completed", "summary": "done", "output": output })).await;

    wait_for(&db, "select coalesce(discovery->>'status' = 'discovering' and discovery->>'workstreamId' is not null, false) from project_tasks where id = 'ptask_dt'").await;
    let found = record(&db).await;
    assert_eq!(found["asked"], json!(["Does the worker machine have Docker and allow loopback TCP?"]));
    let investigation = found["workstreamId"].as_str().unwrap().to_string();
    let (kind, objective): (String, String) = sqlx::query_as("select kind, objective from workstreams where id = $1").bind(&investigation).fetch_one(&db).await.unwrap();
    assert_eq!(kind, "investigation");
    assert!(objective.contains("discovery for the ticket \"Search\"") && objective.contains("Docker") && objective.contains("Where to look: the Mac Studio"), "{objective}");
    assert_eq!(status(&db).await, "in_progress", "still being discovered, not blocked");

    let run = worker.until(Some("lease")).await;
    assert_eq!(run["workstreamId"], json!(investigation), "{run}");
    let report = json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "Docker 27.3 is installed and loopback TCP connects.", "final": true } } });
    worker.send(with(&support::worker::fence(&run), report)).await;
    worker.send(with(&support::worker::fence(&run), json!({ "type": "complete", "status": "completed", "summary": "Docker is installed." }))).await;
    let again = next_discovery_lease(&mut worker).await;
    let objective = again["task"]["objective"].as_str().unwrap();
    assert!(objective.contains("Investigated: 1") && objective.contains("## Investigation findings") && objective.contains(&investigation), "{objective}");
    assert!(objective.contains("Docker 27.3 is installed and loopback TCP connects."), "the report reaches discovery: {objective}");
    assert!(objective.contains("Ticket: ptask_dt") && objective.contains("Actor: user") && objective.contains("## Project state"), "{objective}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_output_file_that_is_not_json_is_sent_back_for_correction_instead_of_failing_discovery() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &["app"]).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db).await;
    let lease = worker.until(Some("lease")).await;
    let error = autopilot_contracts::worker_protocol::output_unusable("discovery.json is not valid JSON (trailing comma at line 4 column 1).");
    finish(&mut worker, &lease, json!({ "type": "complete", "status": "failed", "error": error })).await;

    let again = worker.until(Some("lease")).await;
    assert_ne!(again["runId"], lease["runId"]);
    let objective = again["task"]["objective"].as_str().unwrap();
    assert!(objective.contains("Attempt: 2") && objective.contains("trailing comma at line 4 column 1"), "{objective}");
    assert_eq!(status(&db).await, "in_progress", "still being worked, not handed to a person");
    assert!(record(&db).await.is_null(), "no verdict yet");

    drop(server);
    db.close().await;
    database.close().await;
}
