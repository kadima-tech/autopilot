mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use autopilot_contracts::workflow_events::{set_node_containers, PluginNode};
use autopilot_server::domain::{node_turns, planning_context, views};
use support::worker::{admit, wait_for, with, Worker};
use support::{start, Database};

const FORMAL_SCAN: &str = "autopilot.formal-verification/scanner";
const DEBT_SCAN: &str = "autopilot.tech-debt/scanner";
const PROJECT: &str = "proj_bg";

fn register_scanners() {
    let manifests = [
        ("autopilot.formal-verification", include_str!("../../../plugins/formal-verification/plugin.json")),
        ("autopilot.tech-debt", include_str!("../../../plugins/tech-debt/plugin.json")),
    ];
    let nodes = manifests
        .into_iter()
        .flat_map(|(plugin, manifest)| {
            let manifest: Value = serde_json::from_str(manifest).unwrap();
            let name = manifest["name"].as_str().unwrap().to_string();
            let nodes = manifest["contributes"].as_array().unwrap().iter().filter(|c| c["kind"] == "node");
            nodes.map(|node| PluginNode { plugin: plugin.to_string(), plugin_name: name.clone(), node: node.clone() }).collect::<Vec<_>>()
        })
        .collect();
    set_node_containers(nodes);
}

async fn queue_scan(db: &PgPool, agent: &str, title: &str) -> (String, String) {
    let queued = node_turns::enqueue_node_turn(db, &json!({ "agent": agent, "projectId": PROJECT, "adapter": "scripted", "title": title, "objective": "Scan it." }))
        .await
        .expect("queued");
    let turn = queued["id"].as_str().unwrap().to_string();
    let step: Option<String> = sqlx::query_scalar("select step_workstream_id from node_turns where id = $1").bind(&turn).fetch_one(db).await.unwrap();
    (turn, step.expect("every node turn is listed as a step workstream"))
}

async fn view(db: &PgPool, step: &str) -> Value {
    views::load_workstream_view(db, step).await.unwrap().expect("listed")
}

#[tokio::test(flavor = "multi_thread")]
async fn scans_are_listed_with_their_status_and_why_they_failed() {
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ($1, 'Background', 'background')").bind(PROJECT).execute(&db).await.unwrap();
    register_scanners();

    let (_, debt) = queue_scan(&db, DEBT_SCAN, "Scan the codebase for technical debt").await;
    let debt = view(&db, &debt).await;
    assert_eq!((debt["kind"].as_str(), debt["status"].as_str()), (Some("debt"), Some("queued")), "{debt}");

    sqlx::query("update node_turns set status = 'cancelled' where agent = $1").bind(DEBT_SCAN).execute(&db).await.unwrap();
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;
    let (turn, step) = queue_scan(&db, FORMAL_SCAN, "Scan the codebase for formal model candidates").await;
    let queued = view(&db, &step).await;
    assert_eq!(queued["kind"], json!("background"), "{queued}");
    assert_eq!(queued["projectId"], json!(PROJECT));
    assert!(queued["createdAt"].is_string() && queued["updatedAt"].is_string(), "{queued}");

    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], json!(turn));
    wait_for(&db, &format!("select exists (select 1 from workstreams where id = '{step}' and status = 'running')")).await;
    let fenced = json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": FORMAL_SCAN });
    let refused = "git clone https://github.com/acme/app.git was refused: Permission denied";
    worker.send(with(&fenced, json!({ "type": "complete", "status": "failed", "error": refused }))).await;
    wait_for(&db, &format!("select exists (select 1 from workstreams where id = '{step}' and status = 'failed')")).await;

    let (status, chat) = server.call("GET", &format!("/api/chat/workstream/{step}"), None).await;
    assert_eq!(status, 200, "{chat}");
    let why = format!("Background agent failed: {refused}");
    assert!(chat.to_string().contains(&why), "the log says why: {chat}");

    let read = planning_context::workstream_conversation(&db, &step, PROJECT, None).await.unwrap().expect("the PM reads it");
    assert_eq!(read["workstream"]["kind"], json!("background"), "{read}");
    assert_eq!(read["workstream"]["status"], json!("failed"), "{read}");
    let said: Vec<&str> = read["conversation"].as_array().unwrap().iter().filter_map(|entry| entry["text"].as_str()).collect();
    assert!(said.contains(&why.as_str()), "{read}");

    drop(server);
    db.close().await;
    database.close().await;
}
