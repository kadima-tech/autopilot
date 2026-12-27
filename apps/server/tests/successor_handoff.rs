mod support;

use std::path::Path;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::git::{commit, git};
use support::worker::{admit, execute, fence, require_cards, wait_for, with, Worker};
use support::{start, Database, Server};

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

fn mirror(data_dir: &Path, name: &str) -> String {
    let source = data_dir.join(format!("source-{name}"));
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    commit(&source, "README.md", "hello\n", "Initial commit");
    std::fs::create_dir_all(data_dir.join("repos")).unwrap();
    let mirror = data_dir.join(format!("repos/repo_{name}.git"));
    git(data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
    mirror.display().to_string()
}

async fn seed(db: &PgPool, data_dir: &Path, discovery: Value) {
    let configuration = json!({ "planning": { "workerAdapter": "scripted", "autonomy": "delegate" }, "workflow": discovering_workflow() });
    sqlx::query("insert into projects (id, name, slug, configuration) values ('proj_ho', 'Handoff', 'handoff', $1::jsonb)").bind(configuration.to_string()).execute(db).await.unwrap();
    let (web, app) = (mirror(data_dir, "web"), mirror(data_dir, "app"));
    for statement in [
        format!("insert into repos (id, project_id, name, mirror_path, default_branch, sort_order) values ('repo_web', 'proj_ho', 'web', '{web}', 'main', 0), ('repo_app', 'proj_ho', 'app', '{app}', 'main', 1)"),
        "insert into project_tasks (id, project_id, title, objective, kind, status) values ('ptask_ho', 'proj_ho', 'Fix sign-in', 'Sign-in fails on the app.', 'feature', 'in_progress')".into(),
        "insert into workstreams (id, project_id, repo_id, project_task_id, title, objective, branch, base_branch, repo_ready) values ('ws_web', 'proj_ho', 'repo_web', 'ptask_ho', 'Fix sign-in', 'Sign-in fails on the app.', 'feature/sign-in', 'main', true)".into(),
        "insert into tasks (id, workstream_id, title, objective) values ('task_web', 'ws_web', 'Fix sign-in', 'Sign-in fails on the app.')".into(),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    sqlx::query("update project_tasks set discovery = $1::jsonb where id = 'ptask_ho'").bind(discovery.to_string()).execute(db).await.unwrap();
}

async fn lease_run(db: &PgPool, worker: &mut Worker, repo_switch: Option<Value>) -> Value {
    sqlx::query("insert into runs (id, task_id, workstream_id, adapter, status, repo_switch) values ('run_web', 'task_web', 'ws_web', 'scripted', 'queued', $1::jsonb)")
        .bind(repo_switch.map(|value| value.to_string()))
        .execute(db)
        .await
        .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], "run_web", "{lease}");
    lease
}

fn moved_to_app() -> Value {
    json!({ "repoId": "repo_app", "repoName": "app", "fromRepoId": "repo_web", "fromRepoName": "web", "reason": "the ticket is about the app", "requestedAt": "2026-12-14T10:00:00.000Z" })
}

/// The ticket's delegation by its project manager, on the run that works on it now.
async fn delegated(db: &PgPool) {
    for statement in [
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_ho', 'proj_ho', 'Project manager', 'pm')",
        "insert into delegations (id, request_key, project_id, title, asker_kind, asker_id, asker_surface, asker_chat_id, ticket_id, workstream_id, run_id)
           values ('dlg_ho', 'ho', 'proj_ho', 'Fix sign-in', 'chat', 'pconv_ho', 'planning', 'pconv_ho', 'ptask_ho', 'ws_web', 'run_web')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn carrier(db: &PgPool) -> (Option<String>, bool, i64) {
    sqlx::query_as("select workstream_id, ended_at is null, (select count(*) from agent_reports where delegation_id = d.id) from delegations d where id = 'dlg_ho'").fetch_one(db).await.unwrap()
}

async fn successor(db: &PgPool) -> Option<(String, Option<String>)> {
    sqlx::query_as("select id, repo_id from workstreams where project_task_id = 'ptask_ho' and id <> 'ws_web' order by created_at desc limit 1").fetch_optional(db).await.unwrap()
}

async fn archived(db: &PgPool, id: &str) -> bool {
    sqlx::query_scalar("select archived from workstreams where id = $1").bind(id).fetch_one(db).await.unwrap()
}

async fn discovery_turns(db: &PgPool) -> i64 {
    sqlx::query_scalar("select count(*) from node_turns where project_task_id = 'ptask_ho'").fetch_one(db).await.unwrap()
}

async fn record(db: &PgPool) -> Value {
    sqlx::query_scalar::<_, Option<Value>>("select discovery from project_tasks where id = 'ptask_ho'").fetch_one(db).await.unwrap().unwrap_or(Value::Null)
}

async fn command(server: &Server, kind: &str, payload: Value) -> Value {
    server.call("POST", "/api/commands", Some(&json!({ "type": kind, "payload": payload }))).await.1
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_moves_its_ticket_starts_it_in_the_other_repository_at_once_without_rerunning_discovery() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let discovering = json!({ "status": "discovering", "workstreamId": "ws_web", "updatedAt": "2026-12-14T09:00:00.000Z" });
    seed(&db, &database.data_dir(), discovering).await;
    delegated(&db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    let lease = lease_run(&db, &mut worker, Some(moved_to_app())).await;
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "I moved this ticket to the app repository." }))).await;
    wait_for(&db, "select exists(select 1 from workstreams where project_task_id = 'ptask_ho' and id <> 'ws_web')").await;

    let (next, repo) = successor(&db).await.unwrap();
    assert_eq!(repo.as_deref(), Some("repo_app"), "the work starts in the repository the run named");
    assert!(archived(&db, "ws_web").await, "the run that moved it is closed");
    assert_eq!(discovery_turns(&db).await, 0, "the move is the run's verdict: the workflow's discovery does not hold the start");
    let objective: String = sqlx::query_scalar("select objective from workstreams where id = $1").bind(&next).fetch_one(&db).await.unwrap();
    assert!(objective.contains("This work moved here from web because: the ticket is about the app"), "{objective}");
    assert!(record(&db).await.is_null(), "the discovery the moved run was doing is over, not left as in discovery");
    let pending: i64 = sqlx::query_scalar("select count(*) from approvals where workstream_id = 'ws_web' and status = 'pending'").fetch_one(&db).await.unwrap();
    assert_eq!(pending, 0, "nothing waits on the user");
    assert_eq!(carrier(&db).await, (Some(next), true, 0), "the delegation moved along, and moving is not an ending");

    drop(server);
    db.close().await;
    database.close().await;
}

/// Makes the database refuse a next workstream while the card that starts it still waits, or still owes the start.
async fn require_answer_before_start(db: &PgPool) {
    sqlx::raw_sql(
        "create function start_follows_answer() returns trigger language plpgsql as $$
         begin
           if exists (select 1 from approvals where action = 'handoff_start' and scope->>'taskId' = new.project_task_id
                         and (status = 'pending' or scope->'startOwed' = 'true')) then
             raise exception 'workstream % was committed apart from the answer that starts it', new.id;
           end if;
           return null;
         end $$;
         create constraint trigger start_follows_answer after insert on workstreams
           deferrable initially deferred for each row execute function start_follows_answer();",
    )
    .execute(db)
    .await
    .unwrap();
}

/// Refuses the next workstream, and the word or card that says it could not start, so a start neither happens nor says why.
async fn cut_starts_short(db: &PgPool) {
    sqlx::raw_sql(
        "create sequence starts_cut;
         create function cut_short() returns trigger language plpgsql as $$ begin perform nextval('starts_cut'); raise exception 'cut short'; end $$;
         create trigger cut_short before insert on workstreams for each row execute function cut_short();
         create trigger cut_short before insert on approvals for each row execute function cut_short();
         create trigger cut_short before insert on events for each row when (new.type = 'workstream.unarchived') execute function cut_short();",
    )
    .execute(db)
    .await
    .unwrap();
}

/// Lets starts through again, after a restart or on the server that still runs.
async fn let_starts_through(database: &Database, db: &PgPool, server: Server, restart: bool) -> Server {
    if !restart {
        // The card stays refused: a start that is failing at this moment would store it and be over.
        execute(db, "drop trigger cut_short on workstreams").await;
        return server;
    }
    drop(server);
    execute(db, "drop function cut_short() cascade").await;
    start(&database.data_dir(), &database.url).await
}

async fn waiting_card(db: &PgPool) -> Option<String> {
    sqlx::query_scalar("select id from approvals where workstream_id = 'ws_web' and action = 'handoff_start' and status = 'pending'").fetch_optional(db).await.unwrap()
}

async fn status_of(db: &PgPool, approval_id: &str) -> String {
    sqlx::query_scalar("select status from approvals where id = $1").bind(approval_id).fetch_one(db).await.unwrap()
}

async fn approve(server: &Server, approval_id: &str) -> Value {
    command(server, "approval.resolve", json!({ "approvalId": approval_id, "decision": "approved" })).await
}

/// Lets a run move its ticket while discovery holds it, and returns the card that asks to start it.
async fn card_to_start(server: &Server, db: &PgPool, data_dir: &Path) -> String {
    let split = json!({ "status": "split_proposed", "summary": "Two packages.", "packages": [{ "title": "a", "risk": "r" }, { "title": "b", "risk": "r" }], "updatedAt": "2026-12-14T09:00:00.000Z" });
    seed(db, data_dir, split).await;
    delegated(db).await;
    require_cards(db).await;
    require_answer_before_start(db).await;
    let mut worker = Worker::connect(server).await;
    admit(server, &mut worker).await;
    let lease = lease_run(db, &mut worker, Some(moved_to_app())).await;
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "Moved to app." }))).await;
    wait_for(db, "select exists(select 1 from approvals where workstream_id = 'ws_web' and action = 'handoff_start' and status = 'pending')").await;
    waiting_card(db).await.unwrap()
}

async fn discovery_lets_it_start(db: &PgPool) {
    sqlx::query("update project_tasks set discovery = null where id = 'ptask_ho'").execute(db).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_successor_that_cannot_start_leaves_a_card_that_starts_it() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let approval_id = card_to_start(&server, &db, &database.data_dir()).await;

    assert!(successor(&db).await.is_none());
    assert_eq!(carrier(&db).await, (Some("ws_web".into()), false, 1), "its delegator hears that it stopped");
    assert!(!archived(&db, "ws_web").await, "the workstream stays open with what to do");
    let (title, detail): (String, String) = sqlx::query_as("select title, detail from attention_items where workstream_id = 'ws_web' and kind = 'approval'").fetch_one(&db).await.unwrap();
    assert_eq!(title, "Start this ticket in app");
    assert!(detail.contains("could not start: Discovery recommends splitting this ticket") && detail.contains("Approve to start it now"), "{detail}");
    let status: String = sqlx::query_scalar("select status from workstreams where id = 'ws_web'").fetch_one(&db).await.unwrap();
    assert_eq!(status, "needs_action", "it is a pending action wherever the workstream is shown");

    let refused = approve(&server, &approval_id).await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("still could not start"), "{refused}");
    assert!(!archived(&db, "ws_web").await);
    assert_eq!(status_of(&db, &approval_id).await, "approved", "the answer stands");
    let again = waiting_card(&db).await.expect("a new card asks again");
    assert_ne!(again, approval_id);
    assert_eq!(carrier(&db).await, (Some("ws_web".into()), false, 1), "its delegator is not told twice");

    discovery_lets_it_start(&db).await;
    let started = approve(&server, &again).await;
    assert_eq!(started["ok"], true, "{started}");
    let (next, repo) = successor(&db).await.expect("the successor started");
    assert_eq!(repo.as_deref(), Some("repo_app"));
    assert_eq!(carrier(&db).await, (Some(next), true, 1), "and it is open again");
    assert!(archived(&db, "ws_web").await);
    assert_eq!(status_of(&db, &again).await, "approved");
    assert_eq!(waiting_card(&db).await, None);

    drop(server);
    db.close().await;
    database.close().await;
}

async fn an_approved_start_cut_short(restart: bool) {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let approval_id = card_to_start(&server, &db, &database.data_dir()).await;
    discovery_lets_it_start(&db).await;

    cut_starts_short(&db).await;
    let cut = approve(&server, &approval_id).await;
    assert_eq!(cut["ok"], false, "{cut}");
    assert_eq!(status_of(&db, &approval_id).await, "approved", "the answer was stored before the start");
    assert!(successor(&db).await.is_none());

    let server = let_starts_through(&database, &db, server, restart).await;
    wait_for(&db, "select exists(select 1 from workstreams where project_task_id = 'ptask_ho' and id <> 'ws_web')").await;
    let (next, repo) = successor(&db).await.unwrap();
    assert_eq!(repo.as_deref(), Some("repo_app"));
    assert_eq!(carrier(&db).await, (Some(next), true, 1), "the delegation goes on with it");
    assert!(archived(&db, "ws_web").await);
    assert_eq!(waiting_card(&db).await, None, "nothing is asked again");
    let repeated = approve(&server, &approval_id).await;
    assert_eq!(repeated["error"], "Approval already resolved", "{repeated}");
    let made: i64 = sqlx::query_scalar("select count(*) from workstreams where project_task_id = 'ptask_ho'").fetch_one(&db).await.unwrap();
    assert_eq!(made, 2, "it started once");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_start_that_was_cut_short_happens_after_a_restart() {
    an_approved_start_cut_short(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_start_that_was_cut_short_happens_without_a_restart() {
    an_approved_start_cut_short(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_discovery_run_that_ends_without_a_result_says_so_instead_of_reading_as_in_discovery() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let discovering = json!({ "status": "discovering", "workstreamId": "ws_web", "bug": true, "constraints": ["no downtime"], "updatedAt": "2026-12-14T09:00:00.000Z" });
    seed(&db, &database.data_dir(), discovering).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    let lease = lease_run(&db, &mut worker, None).await;
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "failed", "error": "The harness exited with status 1." }))).await;
    wait_for(&db, "select coalesce(discovery->>'status' = 'needs_human', false) from project_tasks where id = 'ptask_ho'").await;

    let found = record(&db).await;
    let summary = found["summary"].as_str().unwrap();
    assert!(summary.starts_with("The discovery run (ws_web) failed before discovery recorded a result: The harness exited with status 1."), "{summary}");
    assert!(summary.contains("Start the ticket again to re-run discovery"), "it offers the rerun: {summary}");
    assert_eq!((found["failed"].as_bool(), found["bug"].as_bool()), (Some(true), Some(true)));
    assert_eq!(found["constraints"], json!(["no downtime"]));

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_investigation_discovery_waits_on_shows_its_approval_on_the_ticket_and_closing_it_settles_discovery() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let discovering = json!({ "status": "discovering", "workstreamId": "ws_inv", "updatedAt": "2026-12-14T09:00:00.000Z" });
    seed(&db, &database.data_dir(), discovering).await;
    for statement in [
        "insert into workstreams (id, project_id, title, objective, branch, base_branch, status, repo_ready, kind) values ('ws_inv', 'proj_ho', 'Discovery: Fix sign-in', 'Is the staging login reachable?', '', 'main', 'running', true, 'investigation')",
        "insert into tasks (id, workstream_id, title) values ('task_inv', 'ws_inv', 'Discovery: Fix sign-in')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_inv', 'task_inv', 'ws_inv', 'scripted', 'running')",
        "insert into approvals (id, workstream_id, task_id, run_id, action, scope, status) values ('apv_access', 'ws_inv', 'task_inv', 'run_inv', 'access_propose', '{}'::jsonb, 'pending')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let requested = json!({ "approvalId": "apv_access", "runId": "run_inv", "action": "access_propose", "title": "Set up read access to staging", "detail": "An agent identity for staging.", "severity": "normal", "scope": {} });
    let mut tx = db.begin().await.unwrap();
    autopilot_server::domain::store::append_workstream(&mut tx, "ws_inv", &[("approval.requested", requested)], "worker").await.unwrap();
    tx.commit().await.unwrap();

    let tickets = autopilot_server::domain::project_tasks::list_project_task_views(&db, &["proj_ho".to_string()]).await.unwrap();
    let discovery = &tickets.iter().find(|ticket| ticket["id"] == "ptask_ho").unwrap()["discovery"];
    assert_eq!(discovery["label"], autopilot_contracts::discovery::DISCOVERY_WAITING_LABEL, "{discovery}");
    assert_eq!(discovery["open"], true);
    assert_eq!(discovery["waitingOn"]["approvalId"], "apv_access");
    assert_eq!(discovery["waitingOn"]["title"], "Set up read access to staging");
    assert_eq!(discovery["waitingOn"]["workstreamId"], "ws_inv");
    assert_eq!(autopilot_server::plugins::discovery::settle_stopped(&db, Some("ptask_ho"), 0.0).await.unwrap(), Vec::<String>::new(), "it still works");

    sqlx::query("update workstreams set archived = true where id = 'ws_inv'").execute(&db).await.unwrap();
    sqlx::query("update workstreams set archived = true where id = 'ws_web'").execute(&db).await.unwrap();
    assert_eq!(autopilot_server::plugins::discovery::settle_stopped(&db, Some("ptask_ho"), 0.0).await.unwrap(), vec!["ptask_ho".to_string()]);
    let found = record(&db).await;
    assert_eq!(found["status"], "needs_human");
    assert!(found["summary"].as_str().unwrap().starts_with("The investigation discovery waited on (ws_inv) was closed before discovery recorded a result"), "{found}");
    let status: String = sqlx::query_scalar("select status from project_tasks where id = 'ptask_ho'").fetch_one(&db).await.unwrap();
    assert_eq!(status, "planned", "nothing works it, so it is not in progress");

    drop(server);
    db.close().await;
    database.close().await;
}

/// Refuses a next workstream or a card that is committed while the run before it still owes the start.
async fn require_settled_starts(db: &PgPool) {
    sqlx::raw_sql(
        "create function start_is_settled() returns trigger language plpgsql as $$
         begin
           if exists (select 1 from runs r where to_jsonb(r)->'start_owed' = 'true') then
             raise exception '% was committed apart from the start it settles', new.id;
           end if;
           return null;
         end $$;
         create constraint trigger start_is_settled after insert on workstreams deferrable initially deferred for each row execute function start_is_settled();
         create constraint trigger start_is_settled after insert on approvals deferrable initially deferred for each row execute function start_is_settled();",
    )
    .execute(db)
    .await
    .unwrap();
}

const INVESTIGATED: &str = r#"update project_tasks set discovery = null,
    investigation = '{"status":"recorded","workstreamId":"ws_web","whyEarlierFixesDidNotHold":"The cache kept the old session."}'::jsonb where id = 'ptask_ho'"#;

/// Work that goes on in another run when `run_web` ends.
#[derive(Clone, Copy, PartialEq)]
enum GoesOn {
    MovedTicket,
    MovedWithoutTicket,
    Investigated,
}

/// Leases `run_web`, which moves its work or writes its investigation on the ticket, and ends it.
async fn work_and_end(server: &Server, db: &PgPool, repo_switch: Option<Value>) {
    let mut worker = Worker::connect(server).await;
    admit(server, &mut worker).await;
    let investigates = repo_switch.is_none();
    let lease = lease_run(db, &mut worker, repo_switch).await;
    if investigates {
        execute(db, INVESTIGATED).await;
    }
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "It goes on elsewhere." }))).await;
}

/// Ends `run_web` while its next start is cut short, and hands back a server that is free to start again.
async fn ended_with_its_start_cut_short(database: &Database, db: &PgPool, work: GoesOn, restart: bool, before_it_goes_on: &str) -> Server {
    let server = start(&database.data_dir(), &database.url).await;
    seed(db, &database.data_dir(), json!({ "status": "discovering", "workstreamId": "ws_web", "updatedAt": "2026-12-14T09:00:00.000Z" })).await;
    delegated(db).await;
    match work {
        GoesOn::MovedTicket => {}
        GoesOn::MovedWithoutTicket => {
            execute(db, "update workstreams set project_task_id = null where id = 'ws_web'").await;
            execute(db, "update delegations set ticket_id = null where id = 'dlg_ho'").await;
        }
        GoesOn::Investigated => execute(db, "update projects set configuration = configuration - 'workflow' where id = 'proj_ho'").await,
    }
    require_settled_starts(db).await;
    cut_starts_short(db).await;
    work_and_end(&server, db, (work != GoesOn::Investigated).then(moved_to_app)).await;
    wait_for(db, "select is_called from starts_cut").await;
    assert!(next_workstreams(db).await.is_empty());

    execute(db, before_it_goes_on).await;
    let_starts_through(database, db, server, restart).await
}

async fn next_workstreams(db: &PgPool) -> Vec<(String, Option<String>)> {
    sqlx::query_as("select id, repo_id from workstreams where project_id = 'proj_ho' and id <> 'ws_web'").fetch_all(db).await.unwrap()
}

async fn a_next_run_whose_start_was_cut_short(work: GoesOn, restart: bool) {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let server = ended_with_its_start_cut_short(&database, &db, work, restart, "select 1").await;
    wait_for(&db, "select exists(select 1 from workstreams where project_id = 'proj_ho' and id <> 'ws_web')").await;

    let next = next_workstreams(&db).await;
    assert_eq!(next.len(), 1, "it started once: {next:?}");
    let (next, repo) = next[0].clone();
    assert_eq!(repo.as_deref(), Some(if work == GoesOn::Investigated { "repo_web" } else { "repo_app" }));
    assert_eq!(carrier(&db).await, (Some(next), true, 0), "the delegation goes on with it, and nobody was told that it stopped");
    assert!(archived(&db, "ws_web").await);
    let asked: i64 = sqlx::query_scalar("select count(*) from approvals where workstream_id = 'ws_web'").fetch_one(&db).await.unwrap();
    assert_eq!(asked, 0, "nothing waits on the user");
    if work == GoesOn::MovedTicket {
        assert!(record(&db).await.is_null(), "the discovery the moved run was doing is over");
    }

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_ticket_whose_start_was_cut_short_starts_after_a_restart() {
    a_next_run_whose_start_was_cut_short(GoesOn::MovedTicket, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_ticket_whose_start_was_cut_short_starts_without_a_restart() {
    a_next_run_whose_start_was_cut_short(GoesOn::MovedTicket, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_work_without_a_ticket_whose_start_was_cut_short_starts_after_a_restart() {
    a_next_run_whose_start_was_cut_short(GoesOn::MovedWithoutTicket, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn engineering_whose_start_was_cut_short_after_an_investigation_starts_after_a_restart() {
    a_next_run_whose_start_was_cut_short(GoesOn::Investigated, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_was_cut_short_and_then_cannot_happen_leaves_a_card() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let cancelled = "update project_tasks set status = 'cancelled' where id = 'ptask_ho'";
    let server = ended_with_its_start_cut_short(&database, &db, GoesOn::MovedTicket, true, cancelled).await;
    wait_for(&db, "select exists(select 1 from approvals where workstream_id = 'ws_web' and action = 'handoff_start' and status = 'pending')").await;

    assert!(next_workstreams(&db).await.is_empty());
    assert!(!archived(&db, "ws_web").await, "the workstream is open again with what to do");
    assert_eq!(carrier(&db).await, (Some("ws_web".into()), false, 1), "its delegator hears once that it stopped");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ticket_that_discovery_took_after_an_investigation_owes_no_start() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &database.data_dir(), Value::Null).await;
    sqlx::raw_sql(
        "create function not_noted() returns trigger language plpgsql as $$ begin raise exception 'the start could not be noted'; end $$;
         create trigger not_noted before update of sync_state on project_tasks for each row execute function not_noted();",
    )
    .execute(&db)
    .await
    .unwrap();
    work_and_end(&server, &db, None).await;
    wait_for(&db, "select exists(select 1 from events where run_id = 'run_web' and payload->>'message' like 'The investigation is on the ticket.%')").await;

    assert_eq!(discovery_turns(&db).await, 1);
    assert!(archived(&db, "ws_web").await, "discovery works the ticket, so nothing opens the workstream again");
    let (owed, asked): (i64, i64) = sqlx::query_as("select (select count(*) from runs where start_owed), (select count(*) from approvals)").fetch_one(&db).await.unwrap();
    assert_eq!((owed, asked), (0, 0));

    drop(server);
    db.close().await;
    database.close().await;
}
