mod support;

use serde_json::{json, Value};

use support::delegation::{delegate, finish, stage, Stage};
use support::worker::{lease_token, run_tool, wait_for};

async fn read(stage: &Stage, path: &str) -> Value {
    let (status, body) = stage.server.call("GET", path, None).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn steps(stage: &Stage, token: &str, arguments: Value) -> Value {
    run_tool(&stage.server, token, "update_steps", arguments).await.unwrap()["steps"].clone()
}

fn states(steps: &Value) -> Vec<(&str, &str)> {
    steps.as_array().into_iter().flatten().map(|step| (step["name"].as_str().unwrap(), step["state"].as_str().unwrap())).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_steps_a_run_declares_and_updates_are_shown_on_its_views() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    let token = lease_token(&lease);
    let view = format!("/api/workstreams/{workstream}");
    let before = read(&stage, &view).await;
    assert!(before.get("steps").is_none() && before.get("liveStep").is_none(), "{before}");

    let declared = steps(&stage, token, json!({ "steps": [{ "name": "Restart replica" }, { "name": "Verify after restart" }], "replace": true })).await;
    assert_eq!(states(&declared), [("Restart replica", "pending"), ("Verify after restart", "pending")]);
    let moved = json!({ "steps": [{ "name": "Restart replica", "state": "running" }] });
    let running = steps(&stage, token, moved.clone()).await;
    assert_eq!(steps(&stage, token, moved).await, running, "saying it again changes nothing");

    let shown = read(&stage, &view).await;
    assert_eq!(shown["steps"], running, "{shown}");
    assert_eq!(shown["latestRun"]["steps"], running, "{shown}");
    let live = &shown["liveStep"];
    let computer: String = sqlx::query_scalar("select rt.name from runtimes rt join runs r on r.runtime_id = rt.id where r.id = $1").bind(&run).fetch_one(&stage.db).await.unwrap();
    assert_eq!((&live["name"], &live["computer"]), (&json!("Restart replica"), &json!(computer)));
    assert!(live["startedAt"].is_string() && live["finishedAt"].is_null(), "{live}");
    let board = read(&stage, "/api/project-tasks?projectId=proj_del").await;
    let card = board["tasks"].as_array().unwrap().iter().find(|card| card["id"] == "ptask_a").unwrap();
    assert_eq!(card["workstreams"][0]["liveStep"], *live, "{card}");

    let done = json!({ "steps": [{ "name": "Restart replica", "state": "done", "detail": "Back in 4 s" }, { "name": "Verify after restart", "state": "running" }] });
    steps(&stage, token, done).await;
    assert_eq!(states(&steps(&stage, token, json!({})).await), [("Restart replica", "done"), ("Verify after restart", "running")]);
    let events: i64 = sqlx::query_scalar("select count(*) from events where run_id = $1 and type = 'run.steps'").bind(&run).fetch_one(&stage.db).await.unwrap();
    assert_eq!(events, 3, "one event for each change");
    let refused = run_tool(&stage.server, token, "update_steps", json!({ "steps": [{ "name": "A" }, { "name": "A" }] })).await.unwrap_err();
    assert!(refused.contains("twice"), "{refused}");
    let refused = run_tool(&stage.server, token, "update_steps", json!({ "steps": [{ "name": "A", "state": "halfway" }] })).await.unwrap_err();
    assert!(refused.starts_with("steps.0.state: "), "{refused}");

    finish(&mut stage.worker, &lease, "completed", None).await;
    wait_for(&stage.db, &format!("select exists (select 1 from events where run_id = '{run}' and type = 'run.completed')")).await;
    let over = read(&stage, &view).await;
    assert_eq!(states(&over["steps"]), [("Restart replica", "done"), ("Verify after restart", "done")]);
    assert!(over["steps"][1]["finishedAt"].is_string() && over.get("liveStep").is_none(), "{over}");
    let late = run_tool(&stage.server, token, "update_steps", json!({})).await;
    assert!(late.unwrap_err().contains("invalid or has been revoked"), "a finished run changes no steps");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_the_steps() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    let declared = steps(&stage, lease_token(&lease), json!({ "steps": [{ "name": "Restart replica", "state": "done" }] })).await;
    let stage = stage.restart().await;
    assert_eq!(read(&stage, &format!("/api/workstreams/{workstream}")).await["steps"], declared);
    stage.close().await;
}
