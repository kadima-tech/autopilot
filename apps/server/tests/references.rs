//! `GET /api/references` end to end: the workstream, runs, planning action
//! and note behind ids an agent wrote, in the order asked, with unknown ids
//! left out and an oversized request refused. The TypeScript API answers the
//! same route (it serves it when it runs alone, as in the Docker image), and
//! every request here must get the same answer from both.

mod support;

use serde_json::{json, Value};
use support::{start, Database, Server, Side};

/// The Rust answer, after checking the TypeScript API gives the same one.
async fn same(server: &Server, path: &str) -> (u16, Value) {
    let rust = server.call(Side::Rust, "GET", path, None).await;
    let typescript = server.call(Side::TypeScript, "GET", path, None).await;
    assert_eq!(rust, typescript, "GET {path}: rust and typescript differ");
    rust
}

#[tokio::test(flavor = "multi_thread")]
async fn reference_ids_resolve_to_what_they_name() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let server = start(&database.data_dir(), &database.url).await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_ref', 'Refs', 'refs')",
        "insert into workstreams (id, project_id, title, status, branch)
           values ('ws_40d8bfa532', 'proj_ref', 'Ids show as names', 'running', 'agent/refs')",
        "insert into tasks (id, workstream_id, title) values ('task_ref', 'ws_40d8bfa532', 'Ids')",
        "insert into runs (id, task_id, workstream_id, status, adapter, created_at)
           values ('run_00000000a1', 'task_ref', 'ws_40d8bfa532', 'succeeded', 'scripted', now() - interval '1 hour'),
                  ('run_00000000b2', 'task_ref', 'ws_40d8bfa532', 'running', 'scripted', now())",
        "insert into planning_conversations (id, project_id, title) values ('conv_ref', 'proj_ref', 'PM')",
        "insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason, status)
           values ('paction_e6b7833df3', 'conv_ref', 'turn_1', 'k1',
                   '{\"kind\":\"create_task\",\"title\":\"Ship login\"}', 'asked', 'applied')",
        "insert into project_notes (id, project_id, title) values ('pnote_3580a4c83a', 'proj_ref', 'Rough idea')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap();
    }

    let path = "/api/references?ids=pnote_3580a4c83a,run_00000000b2,ws_40d8bfa532,ws_ffffffffff,paction_e6b7833df3,run_00000000a1,ptask_x";
    let (status, answer) = same(&server, path).await;
    assert_eq!(status, 200, "{answer}");
    let references = answer["references"].as_array().unwrap();
    let ids: Vec<&str> = references.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["pnote_3580a4c83a", "run_00000000b2", "ws_40d8bfa532", "paction_e6b7833df3", "run_00000000a1"],
        "in the order asked; unknown ids and tasks left out"
    );
    let by_id = |id: &str| references.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(
        by_id("pnote_3580a4c83a"),
        json!({ "id": "pnote_3580a4c83a", "kind": "note", "projectId": "proj_ref", "title": "Rough idea", "status": "raw" })
    );
    assert_eq!(by_id("ws_40d8bfa532")["title"], "Ids show as names");
    assert_eq!(by_id("ws_40d8bfa532")["kind"], "workstream");
    let latest = by_id("run_00000000b2");
    assert_eq!(
        (latest["kind"].clone(), latest["title"].clone(), latest["workstreamId"].clone(), latest["number"].clone()),
        (json!("run"), json!("Ids show as names"), json!("ws_40d8bfa532"), json!(2))
    );
    assert_eq!(by_id("run_00000000a1")["number"], 1);
    let action = by_id("paction_e6b7833df3");
    assert_eq!(action["conversationId"], "conv_ref");
    assert_eq!(action["action"]["title"], "Ship login");
    assert_eq!(action["status"], "applied");

    let (status, answer) = same(&server, "/api/references").await;
    assert_eq!((status, answer["references"].clone()), (200, json!([])));
    let many: Vec<String> = (0..101).map(|n| format!("ws_{n:010x}")).collect();
    let (status, answer): (u16, Value) = same(&server, &format!("/api/references?ids={}", many.join(","))).await;
    assert_eq!(status, 400, "{answer}");

    drop(server);
    db.close().await;
    database.close().await;
}
