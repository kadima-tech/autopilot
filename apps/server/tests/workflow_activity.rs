//! What a workflow node's run leaves where the Engineering view reads it:
//! a review turn's agent events are kept on its step workstream and read back
//! in its chat as an engineering run's are, and a step that never started
//! says so. What a review or discovery run sends is recorded on the timeline
//! of the workstream it concerns.

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use autopilot_contracts::chat::STEP_NEVER_RAN;
use support::worker::{admit, wait_for, with, Worker};
use support::{start, Database};

const REVIEW: &str = "autopilot.review/agent";
const DISCOVERY: &str = "autopilot.discovery/agent";

async fn seed(db: &PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values ('proj_wa', 'Activity', 'activity')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_work', 'proj_wa', 'Retry the render client', 'agent/retry')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// The review and discovery plugins' node containers, as the server registers
/// them from their manifests, so this process opens a step workstream for their turns too.
fn register_review() {
    let manifests = [("autopilot.review", include_str!("../../../plugins/review/plugin.json")), ("autopilot.discovery", include_str!("../../../plugins/discovery/plugin.json"))];
    let nodes = manifests
        .into_iter()
        .flat_map(|(plugin, manifest)| {
            let manifest: Value = serde_json::from_str(manifest).unwrap();
            let nodes: Vec<(String, Value)> = manifest["contributes"].as_array().unwrap().iter().filter(|c| c["kind"] == "node").map(|c| (plugin.to_string(), c.clone())).collect();
            nodes
        })
        .collect();
    autopilot_contracts::workflow_events::set_node_containers(nodes);
}

/// Queue a review of `ws_work` as the review plugin does; the turn and its step workstream.
async fn queue_review(db: &PgPool) -> (String, String) {
    let queued = autopilot_server::domain::node_turns::enqueue_node_turn(
        db,
        &json!({ "agent": REVIEW, "projectId": "proj_wa", "workstreamId": "ws_work", "adapter": "scripted", "title": "Review #12", "objective": "Review it." }),
    )
    .await
    .expect("queued");
    let turn = queued["id"].as_str().unwrap().to_string();
    let step: String = sqlx::query_scalar("select step_workstream_id from node_turns where id = $1").bind(&turn).fetch_one(db).await.unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
    (turn, step)
}

fn texts(chat: &Value) -> Vec<String> {
    chat["entries"].as_array().into_iter().flatten().filter_map(|entry| entry["text"].as_str().map(str::to_string)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_turn_shows_its_agent_turns_on_its_step_workstream() {
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    seed(&db).await;
    register_review();

    // A step queued and cancelled before any agent took it never ran.
    let (never, never_step) = queue_review(&db).await;
    sqlx::query("update node_turns set status = 'cancelled' where id = $1").bind(&never).execute(&db).await.unwrap();
    sqlx::query("insert into events (workstream_id, type, payload, chat_surface, chat_id) values ($1, 'step.status', $2, 'workstream', $1)")
        .bind(&never_step)
        .bind(json!({ "turnId": never, "status": "cancelled", "message": "Review cancelled" }))
        .execute(&db)
        .await
        .unwrap();
    let (_, chat) = server.call("GET", &format!("/api/chat/workstream/{never_step}"), None).await;
    assert_eq!(texts(&chat).last().map(String::as_str), Some(STEP_NEVER_RAN), "{chat}");

    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    let (turn, step) = queue_review(&db).await;
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], json!(turn));
    let fenced = json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": REVIEW });
    let event = |kind: &str, payload: Value| with(&fenced, json!({ "type": "event", "event": { "type": kind, "payload": payload } }));
    worker.send(event("session.started", json!({ "sessionId": "review-session" }))).await;
    worker.send(event("agent.thinking", json!({ "text": "Reading the diff" }))).await;
    worker.send(event("tool.call", json!({ "callId": "c1", "name": "Read", "args": { "path": "src/client.rs" }, "output": "fn retry()" }))).await;
    worker.send(event("agent.message", json!({ "text": "Approved: the retry is bounded." }))).await;
    wait_for(&db, &format!("select exists (select 1 from events where workstream_id = '{step}' and type = 'agent.message')")).await;

    // Kept on the step, under the turn's id; the judged workstream's timeline is untouched.
    let kept: Vec<(String, Option<String>)> =
        sqlx::query_as("select type, run_id from events where workstream_id = $1 and type <> 'step.status' order by seq").bind(&step).fetch_all(&db).await.unwrap();
    let turn_id = Some(turn.clone());
    assert_eq!(
        kept,
        vec![("agent.thinking".into(), turn_id.clone()), ("tool.call".into(), turn_id.clone()), ("agent.message".into(), turn_id.clone())]
    );
    let judged: i64 = sqlx::query_scalar("select count(*) from events where workstream_id = 'ws_work' and type like 'agent.%'").fetch_one(&db).await.unwrap();
    assert_eq!(judged, 0);
    // The session is still kept for the next turn on the judged workstream.
    wait_for(&db, &format!("select exists (select 1 from sessions where node_turn_id = '{turn}' and workstream_id = 'ws_work')")).await;
    let queued: Value = sqlx::query_scalar("select payload from events where workstream_id = $1 and type = 'step.status' order by seq limit 1").bind(&step).fetch_one(&db).await.unwrap();
    assert_eq!(queued["recordsTurns"], json!(true));

    // The Engineering view's chat shows the turns as an engineering run's.
    let (status, chat) = server.call("GET", &format!("/api/chat/workstream/{step}"), None).await;
    assert_eq!(status, 200, "{chat}");
    assert!(texts(&chat).iter().any(|text| text == "Approved: the retry is bounded."), "{chat}");
    let activity = chat["entries"].as_array().unwrap().iter().find(|entry| entry["activity"].is_object()).expect("an activity burst");
    let tools: Vec<&str> = activity["activity"]["entries"].as_array().unwrap().iter().filter_map(|entry| entry["widget"]["type"].as_str()).collect();
    assert!(tools.contains(&"tool.call"), "{activity}");

    worker.send(with(&fenced, json!({ "type": "complete", "status": "completed", "summary": "Approved." }))).await;
    wait_for(&db, &format!("select exists (select 1 from node_turns where id = '{turn}' and status = 'completed')")).await;
    let (_, chat) = server.call("GET", &format!("/api/chat/workstream/{step}"), None).await;
    assert!(!texts(&chat).iter().any(|text| text == STEP_NEVER_RAN), "a step with turns needs no note: {chat}");

    drop(server);
    db.close().await;
    database.close().await;
}

/// The events of `event` kind `workflow.delivered` records on `workstream`.
async fn delivered_on(db: &PgPool, workstream: &str) -> Vec<String> {
    sqlx::query_scalar("select payload->>'event' from events where workstream_id = $1 and type = 'workflow.delivered' order by seq").bind(workstream).fetch_all(db).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_decision_and_a_discovery_outcome_are_recorded_where_they_belong() {
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    seed(&db).await;
    register_review();
    sqlx::query("insert into project_tasks (id, project_id, title, objective, kind, status, sort_order) values ('ptask_wa', 'proj_wa', 'Search', 'Find things.', 'feature', 'backlog', 0)")
        .execute(&db)
        .await
        .unwrap();
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    // A review of ws_work waiting on its agent, as review_workflow_event leaves it.
    let (turn, _) = queue_review(&db).await;
    let record = json!({
        "id": "pkg_wa:1", "projectId": "proj_wa", "packageId": "pkg_wa", "at": "2026-12-09T00:00:00.000Z", "signal": "package_ready",
        "risk": "low", "reasons": [], "state": "agent_review", "action": "route_agent", "summary": "Queued.", "merge": false,
        "boardStatus": "in_review", "verified": false,
    });
    for (collection, key, value) in [
        ("log", "proj_wa:pkg_wa".to_string(), json!([record])),
        ("pending", format!("proj_wa:{turn}"), json!({ "packageId": "pkg_wa", "payload": { "workstreamId": "ws_work", "id": "pkg_wa" }, "sourceNodeId": null })),
    ] {
        sqlx::query("insert into plugin_storage (plugin_id, collection, key, value, updated_at) values ('autopilot.review', $1, $2, $3, now())")
            .bind(collection)
            .bind(key)
            .bind(value)
            .execute(&db)
            .await
            .unwrap();
    }
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], json!(turn));
    let fenced = json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": REVIEW });
    worker.send(with(&fenced, json!({ "type": "complete", "status": "failed", "error": "The harness stopped." }))).await;
    // The decision record names no workstream; it is recorded on the reviewed one.
    wait_for(&db, "select exists (select 1 from events where workstream_id = 'ws_work' and type = 'workflow.delivered')").await;
    assert_eq!(delivered_on(&db, "ws_work").await, vec!["work.state_changed".to_string()]);

    // A discovery outcome that opens no workstream is recorded on the discovery step.
    let queued = autopilot_server::domain::node_turns::enqueue_node_turn(
        &db,
        &json!({ "agent": DISCOVERY, "projectId": "proj_wa", "projectTaskId": "ptask_wa", "adapter": "scripted", "title": "Discovery: Search", "objective": "Ticket: ptask_wa\nActor: user\nTrigger: board" }),
    )
    .await
    .expect("queued");
    let discovery = queued["id"].as_str().unwrap().to_string();
    let step: String = sqlx::query_scalar("select step_workstream_id from node_turns where id = $1").bind(&discovery).fetch_one(&db).await.unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&db).await.unwrap();
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], json!(discovery));
    let fenced = json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": DISCOVERY });
    worker.send(with(&fenced, json!({ "type": "complete", "status": "failed", "error": "The harness stopped." }))).await;
    wait_for(&db, &format!("select exists (select 1 from events where workstream_id = '{step}' and type = 'workflow.delivered')")).await;
    assert_eq!(delivered_on(&db, &step).await, vec!["work.state_changed".to_string()]);
    let (_, chat) = server.call("GET", &format!("/api/chat/workstream/{step}"), None).await;
    assert!(texts(&chat).iter().any(|text| text.starts_with("Workflow: work.state_changed")), "{chat}");

    drop(server);
    db.close().await;
    database.close().await;
}
