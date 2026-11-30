//! `GET /api/workstreams/:id/stages` end to end: a ticket a split created
//! shows the discovery it came from, its runs, and the verdict of the review
//! node that ran on its pull request; a project whose workflow has the nodes
//! and nothing run yet shows them pending.

mod support;

use serde_json::{json, Value};
use support::{start, Database, Side};

fn kinds(answer: &Value) -> Vec<(String, String)> {
    answer["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stage| (stage["kind"].as_str().unwrap().to_owned(), stage["state"].as_str().unwrap().to_owned()))
        .collect()
}

fn pair(kind: &str, state: &str) -> (String, String) {
    (kind.to_owned(), state.to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workstream_reads_its_discovery_implementation_and_review() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let server = start(&database.data_dir(), &database.url).await;
    let split = json!({
        "status": "split_recorded",
        "summary": "Burst traffic and missing client retry guidance are separate problems.",
        "risks": ["Bursts starve other routes"],
        "packages": [{ "title": "Limit public API bursts", "risk": "bursts" }, { "title": "Document client retry behavior", "risk": "retries" }],
        "decision": { "kind": "split", "decidedBy": "local-user", "decidedAt": "2026-11-30T09:25:00.000Z", "accepted": [], "packages": [], "createdTaskIds": ["pt_st_a", "pt_st_b"] },
        "updatedAt": "2026-11-30T09:21:00.000Z"
    });
    sqlx::query("insert into projects (id, name, slug) values ('proj_st', 'Notes API', 'st')").execute(&db).await.unwrap();
    sqlx::query(
        "insert into project_tasks (id, project_id, title, discovery) values
           ('pt_st', 'proj_st', 'Investigate public API traffic', $1),
           ('pt_st_a', 'proj_st', 'Limit public API bursts', null),
           ('pt_st_b', 'proj_st', 'Document client retry behavior', null)",
    )
    .bind(&split)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "insert into workstreams (id, project_id, project_task_id, title, branch, pr_number)
           values ('ws_st', 'proj_st', 'pt_st_a', 'Limit public API bursts', 'ws-st', 214)",
    )
    .execute(&db)
    .await
    .unwrap();

    let path = "/api/workstreams/ws_st/stages";
    let (status, answer) = server.call(Side::Rust, "GET", path, None).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["workstreamId"], "ws_st");
    assert_eq!(kinds(&answer), vec![pair("discovery", "complete"), pair("implementation", "pending")]);
    let discovery = &answer["stages"][0];
    assert_eq!(discovery["detail"], "2 resulting tickets");
    assert_eq!(discovery["report"]["tickets"][0], json!({ "id": "pt_st_a", "title": "Limit public API bursts" }));

    sqlx::query("insert into tasks (id, workstream_id, title) values ('task_st', 'ws_st', 'Limit public API bursts')").execute(&db).await.unwrap();
    sqlx::query(
        "insert into runs (id, task_id, workstream_id, adapter, status, summary, started_at, finished_at)
           values ('run_st', 'task_st', 'ws_st', 'scripted', 'completed', 'Gateway limiter added.', now() - interval '10 minutes', now() - interval '5 minutes')",
    )
    .execute(&db)
    .await
    .unwrap();
    let verdict = json!({ "outcome": "approve", "summary": "All checks passed.", "comments": [], "appRunPassed": true });
    sqlx::query(
        "insert into node_turns (id, project_id, agent, workstream_id, status, adapter, title, output, started_at, finished_at)
           values ('nturn_st', 'proj_st', 'autopilot.review/agent', 'ws_st', 'completed', 'scripted', 'Review ws_st', $1, now() - interval '4 minutes', now() - interval '1 minute')",
    )
    .bind(&verdict)
    .execute(&db)
    .await
    .unwrap();
    let (status, answer) = server.call(Side::Rust, "GET", path, None).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(kinds(&answer), vec![pair("discovery", "complete"), pair("implementation", "complete"), pair("review", "complete")]);
    assert_eq!(answer["stages"][1]["detail"], "PR #214");
    assert_eq!(answer["stages"][2]["headline"], "Review passed");
    assert_eq!(answer["stages"][2]["report"]["footnote"], "Reviewed PR #214 · ran the app");

    // A project that placed Discovery and Review on its workflow sees them pending.
    sqlx::query("insert into project_tasks (id, project_id, title) values ('pt_st_new', 'proj_st', 'New work')").execute(&db).await.unwrap();
    sqlx::query("insert into workstreams (id, project_id, project_task_id, title, branch) values ('ws_st_new', 'proj_st', 'pt_st_new', 'New work', 'ws-st-new')")
        .execute(&db)
        .await
        .unwrap();
    let node = |id: &str, agent: &str, order: i64, lead: bool| json!({ "id": id, "title": id, "plugin": agent.split('/').next().unwrap(), "agent": agent, "order": order, "lead": lead });
    let workflow = json!({ "workflow": { "version": 1, "name": "Gated", "nodes": [
        node("planning", "autopilot.planning/pm", 0, true),
        node("discovery", "autopilot.discovery/agent", 1, false),
        node("engineering", "autopilot.engineering/agent", 2, false),
        node("review", "autopilot.review/agent", 3, false),
    ] } });
    let (status, answer) = server.call(Side::Rust, "PUT", "/api/projects/proj_st/workflow", Some(&workflow)).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = server.call(Side::Rust, "GET", "/api/workstreams/ws_st_new/stages", None).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(kinds(&answer), vec![pair("discovery", "pending"), pair("implementation", "pending"), pair("review", "pending")]);

    let (status, _) = server.call(Side::Rust, "GET", "/api/workstreams/ws_nope/stages", None).await;
    assert_eq!(status, 404);

    drop(server);
    database.close().await;
}
