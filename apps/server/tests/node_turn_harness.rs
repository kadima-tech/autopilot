//! The harness a workflow step's agent turn is queued on
//! (`domain::task_worker::node_turn_harness`): the step's own choice over
//! the project worker default, a choice that cannot run reported rather than
//! swapped, and no choice at all named as what to set.

mod support;

use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use autopilot_server::domain::task_worker::node_turn_harness;
use serde_json::{json, Value};

use support::{start, Database};

fn discovery(harness: Option<Value>) -> ProjectWorkflowNode {
    let mut node = json!({ "id": "discovery", "title": "Discovery", "plugin": "autopilot.discovery", "agent": "autopilot.discovery/agent", "order": 1, "lead": false });
    if let Some(harness) = harness {
        node["harness"] = harness;
    }
    serde_json::from_value(node).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_runs_on_its_own_harness_or_says_why_it_cannot() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let project = |id: &str, configuration: Value| {
        let db = db.clone();
        let id = id.to_string();
        async move {
            sqlx::query("insert into projects (id, name, slug, configuration) values ($1, $1, $1, $2)").bind(&id).bind(configuration).execute(&db).await.unwrap();
        }
    };
    project("proj_node", json!({ "planning": { "workerAdapter": "claude" } })).await;
    project("proj_default", json!({ "planning": { "workerAdapter": "scripted" } })).await;
    project("proj_none", json!({})).await;

    let chosen = node_turn_harness(&db, "proj_node", Some(&discovery(Some(json!({ "adapter": "scripted" })))), "Discovery").await.unwrap();
    assert_eq!(chosen.map(|harness| harness.adapter), Ok("scripted".to_string()), "the node's choice wins over the project worker default");

    let unavailable = node_turn_harness(&db, "proj_default", Some(&discovery(Some(json!({ "adapter": "claude", "model": "opus" })))), "Discovery").await.unwrap();
    let error = unavailable.err().expect("an unavailable choice is not swapped for the project default");
    assert!(error.starts_with("Discovery's harness cannot run: "), "{error}");

    let defaulted = node_turn_harness(&db, "proj_default", Some(&discovery(None)), "Discovery").await.unwrap();
    assert_eq!(defaulted.map(|harness| harness.adapter), Ok("scripted".to_string()));

    let none = node_turn_harness(&db, "proj_none", Some(&discovery(None)), "Discovery").await.unwrap();
    assert!(none.err().unwrap().contains("choose one for this step on the workflow screen, or set the project worker default"));
    let missing = node_turn_harness(&db, "proj_gone", None, "Discovery").await.unwrap();
    assert_eq!(missing.err().as_deref(), Some("Discovery cannot find this project."));

    drop(server);
    db.close().await;
    database.close().await;
}
