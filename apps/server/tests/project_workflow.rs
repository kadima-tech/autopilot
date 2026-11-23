//! `GET`/`PUT /api/projects/:id/workflow` end to end: the default for a
//! project that never saved one, the one validation rule (exactly one Project
//! Lead), two projects holding different workflows, `project.update` leaving
//! the workflow alone, and the saved workflow surviving a restart.

mod support;

use serde_json::{json, Value};
use support::{start, Database, Side};

fn node(id: &str, order: i64, lead: bool) -> Value {
    json!({ "id": id, "title": id, "plugin": format!("autopilot.{id}"), "view": format!("autopilot.{id}/view"), "order": order, "lead": lead })
}

fn workflow(name: &str, nodes: Vec<Value>) -> Value {
    json!({ "workflow": { "version": 1, "name": name, "nodes": nodes } })
}

fn views(answer: &Value) -> Vec<String> {
    answer["workflow"]["nodes"].as_array().unwrap().iter().map(|n| n["view"].as_str().unwrap().to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_reads_and_saves_its_own_workflow() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let server = start(&database.data_dir(), &database.url).await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_wf_a', 'A', 'wf-a'), ('proj_wf_b', 'B', 'wf-b')")
        .execute(&db)
        .await
        .unwrap();
    let (a, b) = ("/api/projects/proj_wf_a/workflow", "/api/projects/proj_wf_b/workflow");

    // Never saved: the default, Planning leading Engineering, Design, Canvas.
    let (status, answer) = server.call(Side::Rust, "GET", a, None).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["source"], "default");
    assert_eq!(
        views(&answer),
        ["autopilot.planning/view", "autopilot.engineering/view", "autopilot.design/view", "autopilot.canvas/view"]
    );
    assert_eq!(answer["workflow"]["nodes"][0]["lead"], true);
    assert_eq!(answer["workflow"]["nodes"][3]["order"], 3);

    // Refusals: no lead, two leads, no document, an unknown project.
    let (status, answer) = server.call(Side::Rust, "PUT", a, Some(&workflow("x", vec![node("planning", 0, false)]))).await;
    assert_eq!(status, 400);
    assert_eq!(answer["error"], "A workflow needs exactly one Project Lead; no node is marked as the lead.");
    assert_eq!(answer["issues"][0]["path"], json!(["nodes"]));
    let two = workflow("x", vec![node("planning", 0, true), node("design", 1, true)]);
    let (status, answer) = server.call(Side::Rust, "PUT", a, Some(&two)).await;
    assert_eq!(status, 400);
    assert_eq!(answer["error"], "A workflow needs exactly one Project Lead; 2 nodes are marked as the lead (planning, design).");
    let (status, _) = server.call(Side::Rust, "PUT", a, Some(&json!({}))).await;
    assert_eq!(status, 400);
    let (status, _) = server.call(Side::Rust, "GET", "/api/projects/nope/workflow", None).await;
    assert_eq!(status, 404);
    let (status, _) = server.call(Side::Rust, "GET", a, None).await;
    assert_eq!(status, 200, "a refused save stores nothing");

    // Two projects, two workflows.
    let only_engineering = workflow("Lean", vec![node("planning", 0, true), node("engineering", 1, false)]);
    let (status, answer) = server.call(Side::Rust, "PUT", a, Some(&only_engineering)).await;
    assert_eq!((status, answer["source"].clone(), answer["ok"].clone()), (200, json!("saved"), json!(true)), "{answer}");
    let design_first = workflow("Design led", vec![node("design", 0, false), node("planning", 5, true)]);
    server.call(Side::Rust, "PUT", b, Some(&design_first)).await;
    let (_, read_a) = server.call(Side::Rust, "GET", a, None).await;
    let (_, read_b) = server.call(Side::Rust, "GET", b, None).await;
    assert_eq!(read_a["workflow"]["name"], "Lean");
    assert_eq!(views(&read_a), ["autopilot.planning/view", "autopilot.engineering/view"]);
    assert_eq!(read_b["workflow"]["name"], "Design led");
    assert_eq!(read_b["source"], "saved");

    // Saving the configuration as a whole neither drops nor replaces it.
    let update = json!({ "type": "project.update", "payload": { "projectId": "proj_wf_a", "configuration": { "workflow": { "bogus": true }, "other": 1 } } });
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&update)).await;
    assert_eq!(status, 200, "{answer}");
    let (_, after_update) = server.call(Side::Rust, "GET", a, None).await;
    assert_eq!(after_update["workflow"]["name"], "Lean");
    let other: Value = sqlx::query_scalar("select configuration -> 'other' from projects where id = 'proj_wf_a'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(other, json!(1), "the rest of the configuration is saved");

    // A restart reads what was saved.
    drop(server);
    let server = start(&database.data_dir(), &database.url).await;
    let (_, restarted) = server.call(Side::Rust, "GET", a, None).await;
    assert_eq!(restarted["workflow"]["name"], "Lean");
    assert_eq!(restarted["source"], "saved");

    drop(server);
    db.close().await;
    database.close().await;
}
