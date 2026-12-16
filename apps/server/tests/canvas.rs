mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::{start, Database, Server};

const APPROVED_CLOSED: &str = "A proposal on this ticket is already approved and handed to engineering.";

async fn run(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

fn app_ops() -> Value {
    json!([
        { "op": "room.add", "id": "app", "title": "Application", "role": "app" },
        { "op": "frame.add", "id": "home", "room": "app", "name": "Home", "heading": "Welcome", "action": "Sign in", "next": "signin" },
        { "op": "frame.add", "id": "signin", "room": "app", "name": "Sign in", "action": "Continue" },
        { "op": "frame.add", "id": "detail", "room": "app", "name": "Inbox" },
    ])
}

/// A feature ticket with its design ticket and review in project p1.
const DESIGN_TICKET: &[&str] = &[
    "insert into projects (id, name, slug) values ('p1', 'One', 'one')",
    "insert into project_tasks (id, project_id, title, kind, status) values ('task_f', 'p1', 'Ticket detail v2', 'feature', 'backlog')",
    "insert into project_tasks (id, project_id, title, kind, status, design_for_task_id) values ('task_d', 'p1', 'Redesign ticket detail', 'design', 'backlog', 'task_f')",
    "insert into design_reviews (id, project_id, project_task_id, design_for_task_id, context, title, brief, mode) values ('dr1', 'p1', 'task_d', 'task_f', '{}', 'Ticket detail', 'b', 'annotated-spec')",
    "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values ('repo_p1', 'p1', 'web', '/mirrors/p1.git', 'https://github.com/acme/p1.git', 'main', 0)",
];

fn canvas_workflow() -> Value {
    json!({
        "version": 1, "name": "Mine", "entry": "planning",
        "nodes": [
            { "id": "planning", "title": "Planning", "plugin": "autopilot.planning", "view": "autopilot.planning/view", "agent": "autopilot.planning/pm", "order": 0, "lead": true },
            { "id": "engineering", "title": "Engineering", "plugin": "autopilot.engineering", "view": "autopilot.engineering/view", "agent": "autopilot.engineering/agent", "order": 1 },
            { "id": "canvas", "title": "Canvas", "plugin": "autopilot.canvas", "view": "autopilot.canvas/view", "agent": "autopilot.canvas/agent", "order": 2 },
        ],
        "links": [{ "from": "planning", "to": "engineering", "trigger": "ticket.ready" }, { "from": "planning", "to": "canvas", "trigger": "design.requested" }],
    })
}

async fn configure(db: &PgPool, workflow: &Value) {
    let configuration = json!({ "workflow": workflow, "planning": { "workerAdapter": "scripted", "autonomy": "delegate" } });
    sqlx::query("update projects set configuration = $1::jsonb where id = 'p1'").bind(configuration.to_string()).execute(db).await.unwrap();
}

async fn canvas_post(server: &Server, action: &str, body: Value) -> (u16, Value) {
    server.call("POST", &format!("/api/canvas/p1/tickets/task_d/{action}"), Some(&body)).await
}

/// The design ticket with a chosen proposal, in a workflow that carries `design.approved` to Engineering.
async fn approvable(server: &Server, db: &PgPool) {
    run(db, DESIGN_TICKET).await;
    canvas_post(server, "pickup", json!({})).await;
    let round = json!({ "ops": [{ "op": "room.add", "id": "round_1", "title": "Round 1" }, { "op": "frame.add", "id": "r1p1", "room": "round_1", "name": "Split", "kind": "html", "html": "<h1>Split</h1>" }] });
    canvas_post(server, "ops", round).await;
    canvas_post(server, "choose", json!({ "frame": "r1p1" })).await;
    let mut workflow = canvas_workflow();
    workflow["links"].as_array_mut().unwrap().push(json!({ "from": "canvas", "to": "engineering", "trigger": "design.approved" }));
    configure(db, &workflow).await;
}

async fn handoffs(db: &PgPool) -> i64 {
    sqlx::query_scalar("select count(*) from design_versions where review_id = 'dr1' and stage = 'handoff'").fetch_one(db).await.unwrap()
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_canvas_offers_only_the_projects_canvas_kind_conversation() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    run(&db, &["insert into projects (id, name, slug) values ('p1', 'One', 'one')"]).await;
    let linked = async || server.call("GET", "/api/canvas/p1", None).await.1["links"]["conversationId"].clone();

    run(&db, &["insert into planning_conversations (id, project_id, title, kind) values ('pconv_breakout', 'p1', 'Design canvas', 'breakout')"]).await;
    assert_eq!(linked().await, Value::Null);
    run(&db, &["insert into planning_conversations (id, project_id, title, kind) values ('pconv_canvas', 'p1', 'Design canvas', 'canvas')"]).await;
    assert_eq!(linked().await, "pconv_canvas");

    let (status, missing) = server.call("GET", "/api/canvas/p_missing", None).await;
    assert_eq!((status, missing["error"].as_str()), (404, Some("Project not found")));
    let (status, stale) = server.call("POST", "/api/canvas/p1/pending/later", Some(&json!({}))).await;
    assert_eq!(status, 400, "{stale}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_canvas_keeps_versions_and_a_users_draft() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    run(&db, &["insert into projects (id, name, slug) values ('p1', 'One', 'one')"]).await;

    let (status, applied) = server.call("POST", "/api/canvas/p1/ops", Some(&json!({ "ops": app_ops(), "title": "Mapped the app" }))).await;
    assert_eq!((status, applied["canvas"]["revision"].as_i64()), (200, Some(1)), "{applied}");
    let (status, refused) = server.call("POST", "/api/canvas/p1/ops", Some(&json!({ "ops": [{ "op": "frame.remove", "frame": "ghost" }] }))).await;
    assert_eq!((status, refused["error"].as_str()), (400, Some("There is no frame \"ghost\" on the canvas.")));
    let (status, invalid) = server.call("POST", "/api/canvas/p1/ops", Some(&json!({ "ops": [{ "op": "nope" }] }))).await;
    assert_eq!(status, 400);
    assert!(invalid["error"].as_str().unwrap().starts_with("The change is not valid:"), "{invalid}");

    let draft = json!({ "ops": [{ "op": "frame.update", "frame": "home", "heading": "Draft" }], "draft": true });
    server.call("POST", "/api/canvas/p1/ops", Some(&draft)).await;
    let (_, read) = server.call("GET", "/api/canvas/p1", None).await;
    assert_eq!(read["canvas"]["frames"][0]["heading"], "Welcome");
    assert_eq!(read["preview"]["frames"][0]["heading"], "Draft");
    assert_eq!(read["canvas"]["rooms"][0]["stamp"], "App");
    assert!(read["tokens"]["colors"]["primary"].is_string());
    let (status, committed) = server.call("POST", "/api/canvas/p1/pending/accept", Some(&json!({}))).await;
    assert_eq!((status, committed["canvas"]["frames"][0]["heading"].as_str()), (200, Some("Draft")));

    let (_, version) = server.call("GET", "/api/canvas/p1/versions/1", None).await;
    assert_eq!(version["version"]["title"], "Mapped the app");
    assert_eq!(server.call("GET", "/api/canvas/p1/versions/99", None).await.0, 404);
    let (status, restored) = server.call("POST", "/api/canvas/p1/restore", Some(&json!({ "revision": 1 }))).await;
    assert_eq!((status, restored["canvas"]["revision"].as_i64(), restored["canvas"]["frames"][0]["heading"].as_str()), (200, Some(3), Some("Welcome")));

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn design_tickets_are_listed_picked_up_for_a_view_chosen_on_and_reset() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    run(
        &db,
        &[
            "insert into projects (id, name, slug) values ('p1', 'One', 'one')",
            "insert into project_tasks (id, project_id, title, kind, status) values ('task_f', 'p1', 'Ticket detail v2', 'feature', 'backlog')",
            "insert into project_tasks (id, project_id, title, kind, status, design_for_task_id) values ('task_d', 'p1', 'Redesign ticket detail', 'design', 'backlog', 'task_f')",
            "insert into project_tasks (id, project_id, title, kind, status) values ('task_e', 'p1', 'Second design', 'design', 'backlog')",
            "insert into project_tasks (id, project_id, title, kind, status) values ('task_old', 'p1', 'Old design', 'design', 'done')",
        ],
    )
    .await;
    server.call("POST", "/api/canvas/p1/ops", Some(&json!({ "ops": app_ops() }))).await;
    let list = async || server.call("GET", "/api/canvas/p1", None).await.1["tickets"].clone();

    let listed = list().await;
    assert_eq!(ids(&listed), ["task_d", "task_e"], "done tickets are not offered");
    assert_eq!((listed[0]["feature"].as_str(), listed[0]["picked"].as_bool(), listed[0]["view"].clone()), (Some("Ticket detail v2"), Some(false), Value::Null));

    assert_eq!(server.call("POST", "/api/canvas/p1/tickets/task_d/pickup", Some(&json!({ "view": "nope" }))).await.0, 400);
    let (status, picked) = server.call("POST", "/api/canvas/p1/tickets/task_d/pickup", Some(&json!({ "view": "detail" }))).await;
    assert_eq!((status, picked["firstPickup"].as_bool()), (200, Some(true)), "{picked}");
    let conversation = picked["conversationId"].as_str().unwrap().to_string();
    let title: String = sqlx::query_scalar("select title from planning_conversations where id=$1").bind(&conversation).fetch_one(&db).await.unwrap();
    assert_eq!(title, "Design: Redesign ticket detail");

    let round = json!({ "ops": [{ "op": "room.add", "id": "round_1", "title": "Round 1" }, { "op": "frame.add", "id": "r1p1", "room": "round_1", "name": "Split" }, { "op": "frame.add", "id": "r1p2", "room": "round_1", "name": "Tabs" }] });
    assert_eq!(server.call("POST", "/api/canvas/p1/tickets/task_d/ops", Some(&round)).await.0, 200);
    assert_eq!(server.call("POST", "/api/canvas/p1/tickets/task_e/ops", Some(&round)).await.0, 400, "a ticket not picked up has no canvas to edit");
    let (status, merged) = server.call("POST", "/api/canvas/p1/tickets/task_d/ops", Some(&json!({ "ops": [{ "op": "room.merge", "room": "round_1" }] }))).await;
    assert_eq!(status, 400, "{merged}");
    let after = list().await;
    let fields = |entry: &Value| (entry["picked"].clone(), entry["view"].clone(), entry["viewName"].clone(), entry["rounds"].clone(), entry["proposals"].clone());
    assert_eq!(fields(&after[0]), (json!(true), json!("detail"), json!("Inbox"), json!(1), json!(2)));

    let (_, page) = server.call("GET", "/api/canvas/p1/tickets/task_d", None).await;
    assert_eq!(ids(&page["canvas"]["frames"]), ["r1p1", "r1p2"]);
    assert_eq!(page["ticket"]["id"], "task_d");
    assert_eq!(server.call("GET", "/api/canvas/p1/tickets/task_missing", None).await.0, 404);

    assert_eq!(server.call("POST", "/api/canvas/p1/tickets/task_d/choose", Some(&json!({ "frame": "zz" }))).await.0, 400);
    let (_, chosen) = server.call("POST", "/api/canvas/p1/tickets/task_d/choose", Some(&json!({ "frame": "r1p2" }))).await;
    assert_eq!(chosen["link"]["chosen"], "r1p2");
    assert_eq!(list().await[0]["chosen"], "r1p2");

    assert_eq!(server.call("POST", "/api/canvas/p1/tickets/task_e/reset", Some(&json!({}))).await.0, 400, "a ticket not picked up has nothing to reset");
    let (status, reset) = server.call("POST", "/api/canvas/p1/tickets/task_d/reset", Some(&json!({}))).await;
    assert_eq!(status, 200, "{reset}");
    assert_ne!(reset["conversationId"].as_str(), Some(conversation.as_str()), "the sub-agent starts over in a fresh conversation");
    let (_, page) = server.call("GET", "/api/canvas/p1/tickets/task_d", None).await;
    assert_eq!((page["canvas"]["frames"].clone(), page["ticket"]["rounds"].clone(), page["ticket"]["chosen"].clone(), page["ticket"]["picked"].clone()), (json!([]), json!(0), Value::Null, json!(true)));
    assert_eq!(ids(&server.call("GET", "/api/canvas/p1", None).await.1["canvas"]["frames"]), ["home", "signin", "detail"], "the application canvas is not affected");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn approving_the_chosen_proposal_pins_it_for_engineering_once_the_workflow_can_carry_it() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    run(&db, DESIGN_TICKET).await;
    let post = async |action: &str, body: Value| canvas_post(&server, action, body).await;
    post("pickup", json!({})).await;
    let round = json!({ "ops": [{ "op": "room.add", "id": "round_1", "title": "Round 1" }, { "op": "frame.add", "id": "r1p1", "room": "round_1", "name": "Split", "kind": "html", "html": "<h1>Split</h1>" }] });
    post("ops", round).await;

    let (_, unchosen) = post("approve", json!({})).await;
    assert!(unchosen["error"].as_str().unwrap().contains("Choose a proposal before approving it"));
    post("choose", json!({ "frame": "r1p1" })).await;

    let mut workflow = canvas_workflow();
    configure(&db, &workflow).await;
    let (status, refused) = post("approve", json!({})).await;
    assert_eq!(status, 400, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("Canvas node in this project's workflow is not connected to Engineering"), "{refused}");
    let pinned: Option<String> = sqlx::query_scalar("select design_spec_version_id from project_tasks where id='task_f'").fetch_one(&db).await.unwrap();
    assert_eq!(pinned, None, "nothing is written when the workflow cannot carry it");
    let (_, waiting) = server.call("GET", "/api/canvas/p1/tickets/task_d", None).await;
    assert_eq!((waiting["ticket"]["chosen"].clone(), waiting["ticket"]["approved"].clone()), (json!("r1p1"), Value::Null));

    workflow["links"].as_array_mut().unwrap().push(json!({ "from": "canvas", "to": "engineering", "trigger": "design.approved" }));
    configure(&db, &workflow).await;
    let (status, approved) = post("approve", json!({})).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(approved["ticket"]["approved"], "r1p1");
    let (version_id, objective): (String, String) = sqlx::query_as("select design_spec_version_id, objective from project_tasks where id='task_f'").fetch_one(&db).await.unwrap();
    let (stage, status, artifact): (String, String, Value) = sqlx::query_as("select stage, status, artifact from design_versions where id=$1").bind(&version_id).fetch_one(&db).await.unwrap();
    assert_eq!((stage.as_str(), status.as_str(), artifact["format"].as_str(), artifact["body"].as_str()), ("spec", "approved", Some("html"), Some("<h1>Split</h1>")));
    assert!(objective.contains("Pinned design spec"), "{objective}");
    let review: String = sqlx::query_scalar("select status from design_reviews where id='dr1'").fetch_one(&db).await.unwrap();
    let ticket: String = sqlx::query_scalar("select status from project_tasks where id='task_d'").fetch_one(&db).await.unwrap();
    assert_eq!((review.as_str(), ticket.as_str()), ("handed_off", "done"));
    // The approval went along the Canvas → Engineering link as design.approved, which started the implementation ticket.
    let (status, last): (String, Value) = sqlx::query_as("select status, sync_state->'lastStart' from project_tasks where id='task_f'").fetch_one(&db).await.unwrap();
    assert_eq!((status.as_str(), last["trigger"].as_str(), last["state"].as_str()), ("in_progress", Some("design_approved"), Some("started")), "{last}");
    let started: i64 = sqlx::query_scalar("select count(*) from workstreams where project_task_id='task_f'").fetch_one(&db).await.unwrap();
    assert_eq!(started, 1);

    for action in ["choose", "approve", "reset"] {
        assert_eq!(post(action, json!({ "frame": "r1p1" })).await.1["error"], APPROVED_CLOSED, "{action}");
    }

    drop(server);
    db.close().await;
    database.close().await;
}

/// `CancelledTicketStaysCancelled` in `verification/design-handoff`.
#[tokio::test(flavor = "multi_thread")]
async fn approving_a_cancelled_design_ticket_leaves_it_cancelled() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    approvable(&server, &db).await;
    run(&db, &["update project_tasks set status = 'cancelled' where id = 'task_d'"]).await;

    let answer = canvas_post(&server, "approve", json!({})).await;

    let ticket: String = sqlx::query_scalar("select status from project_tasks where id = 'task_d'").fetch_one(&db).await.unwrap();
    assert_eq!((ticket.as_str(), handoffs(&db).await), ("cancelled", 0), "{answer:?}");
}
