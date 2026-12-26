mod support;

use std::time::Duration;

use serde_json::{json, Value};

use support::delegation::{act, delegate, finish, stage, Stage, PM_TOKEN};
use support::worker::{execute, lease_token, queue_run_since, run_tool, wait_for, wake};
use support::TOKEN;

async fn shows(stage: &Stage, tiles: Value) -> (u16, Value) {
    let body = json!({ "tool": "evidence", "input": { "tiles": tiles } });
    let response = stage.server.http.post(format!("{}/api/planning/tools", stage.server.base)).bearer_auth(PM_TOKEN).json(&body).send().await.unwrap();
    (response.status().as_u16(), response.json().await.unwrap_or(Value::Null))
}

async fn entries(stage: &Stage) -> Vec<Value> {
    let (status, chat) = stage.server.call("GET", "/api/chat/planning/pconv_del", None).await;
    assert_eq!(status, 200, "{chat}");
    chat["entries"].as_array().unwrap().clone()
}

async fn widgets(stage: &Stage, kind: &str) -> Vec<Value> {
    entries(stage).await.into_iter().filter(|entry| entry["widget"]["type"] == kind).map(|entry| entry["widget"]["data"].clone()).collect()
}

async fn tiles(stage: &Stage) -> Vec<Value> {
    widgets(stage, "evidence").await.first().map(|data| data["tiles"].as_array().unwrap().clone()).unwrap_or_default()
}

async fn agent(stage: &Stage, workstream: &str) -> Value {
    let (status, group) = stage.server.call("GET", &format!("/api/workstreams/{workstream}/agents"), None).await;
    assert_eq!(status, 200, "{group}");
    group["agents"].as_array().unwrap().iter().find(|agent| agent["workstreamId"] == workstream).unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tile_says_how_the_run_stands_at_each_read() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    let (status, shown) = shows(&stage, json!([{ "kind": "run", "workstreamId": workstream, "label": "The cart" }, { "kind": "ci", "workstreamId": workstream, "check": "Unit" }])).await;
    assert_eq!((status, &shown["result"]["tiles"]), (200, &json!(2)), "{shown}");

    let first = tiles(&stage).await;
    assert_eq!((&first[0]["tile"]["label"], &first[0]["work"]["agent"]["state"], &first[0]["work"]["agent"]["runId"]), (&json!("The cart"), &json!("leased"), &json!(run)), "{first:?}");
    assert_eq!((&first[1]["tile"]["check"], &first[1]["work"]["ci"]), (&json!("Unit"), &Value::Null), "CI was not read yet: {first:?}");

    run_tool(&stage.server, lease_token(&lease), "update_steps", json!({ "steps": [{ "name": "Add the tax", "state": "running" }] })).await.unwrap();
    assert_eq!(tiles(&stage).await[0]["work"]["agent"]["steps"][0]["name"], "Add the tax", "the same message shows the step");
    let reading = json!({ "state": "ok", "status": "running", "conclusion": null, "verifiedAt": "2026-12-26T09:00:00.000Z", "checks": [{ "name": "Unit", "status": "running", "url": null }] });
    execute(&stage.db, &format!("update workstreams set ci_status = '{reading}' where id = '{workstream}'")).await;
    assert_eq!(tiles(&stage).await[1]["work"]["ci"], reading);

    finish(&mut stage.worker, &lease, "completed", None).await;
    wait_for(&stage.db, &format!("select exists (select 1 from runs where id = '{run}' and status = 'completed')")).await;
    assert_eq!(tiles(&stage).await[0]["work"]["agent"]["state"], "completed");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tile_names_only_work_of_its_own_project() {
    let Some(stage) = stage().await else { return };
    execute(&stage.db, "insert into projects (id, name, slug) values ('proj_else', 'Else', 'else')").await;
    execute(&stage.db, "insert into workstreams (id, project_id, title, branch) values ('ws_else', 'proj_else', 'Else', 'else')").await;
    let (_, refused) = shows(&stage, json!([{ "kind": "run", "workstreamId": "ws_else" }])).await;
    assert!(refused["ok"] == json!(false) && refused["error"].as_str().unwrap().contains("ws_else"), "{refused}");
    let (_, empty) = shows(&stage, json!([])).await;
    assert!(empty["error"].as_str().unwrap().contains("Name at least one run or CI check"), "{empty}");
    assert_eq!(widgets(&stage, "evidence").await, Vec::<Value>::new());
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_card_of_a_started_agent_follows_its_work() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, run) = delegate(&stage.server, &stage.db, "ptask_b").await;
    let started = async |stage: &Stage| widgets(stage, "planning.action").await.into_iter().find(|data| data["kind"] == "outcome").unwrap();
    let lease = stage.lease_of(&run).await;
    let card = started(&stage).await;
    assert_eq!((&card["work"]["agent"]["workstreamId"], &card["work"]["agent"]["state"]), (&json!(workstream), &json!("leased")), "{card}");
    finish(&mut stage.worker, &lease, "completed", None).await;
    wait_for(&stage.db, &format!("select exists (select 1 from runs where id = '{run}' and status = 'completed')")).await;
    assert_eq!(started(&stage).await["work"]["agent"]["state"], "completed");

    let made = act(&stage.server, "a-ticket", json!({ "kind": "create_task", "title": "Later", "objective": "Not now" })).await;
    assert_eq!(made["result"]["status"], "applied", "{made}");
    let others: Vec<Value> = widgets(&stage, "planning.action").await.into_iter().filter(|data| data["payload"]["action"]["kind"] == "create_task").collect();
    assert!(!others.is_empty() && others.iter().all(|data| data.get("work").is_none()), "only a start has work: {others:?}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_work_says_for_what_and_a_change_of_that_is_sent() {
    let Some(stage) = stage().await else { return };
    let mut stream = stage.server.http.get(format!("{}/api/stream", stage.server.base)).bearer_auth(TOKEN).send().await.unwrap();
    execute(&stage.db, "insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").await;
    queue_run_since(&stage.db, "held", 1, Some("rt_gone")).await;
    wake(&stage.db).await;
    wait_for(&stage.db, "select waiting is not null from runs where id = 'held'").await;
    let said: String = sqlx::query_scalar("select waiting from runs where id = 'held'").fetch_one(&stage.db).await.unwrap();

    let mut heard = String::new();
    let sent = async {
        while !(heard.contains("\"ws_held\"") && heard.contains(&said)) {
            heard.push_str(&String::from_utf8_lossy(&stream.chunk().await.unwrap().expect("the stream stays open")));
        }
    };
    tokio::time::timeout(Duration::from_secs(20), sent).await.expect("the workstream is sent with what it waits for");

    let held = agent(&stage, "ws_held").await;
    assert_eq!((&held["state"], &held["waiting"]), (&json!("queued"), &json!(said)), "{held}");
    let (_, view) = stage.server.call("GET", "/api/workstreams/ws_held", None).await;
    assert_eq!(view["latestRun"]["waiting"], json!(said), "{view}");
    execute(&stage.db, "update runs set status = 'cancelled' where id = 'held'").await;
    assert!(agent(&stage, "ws_held").await.get("waiting").is_none(), "work that ended waits for nothing");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_work_says_where_it_came_from() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, run) = delegate(&stage.server, &stage.db, "ptask_c").await;
    stage.lease_of(&run).await;
    assert!(agent(&stage, &workstream).await.get("moved").is_none());
    execute(
        &stage.db,
        &format!(
            "insert into env_switches (id, run_id, workstream_id, lease_id, from_runtime_id, to_runtime_id, needs, why, status, committed_at)
             select 'switch_c', r.id, r.workstream_id, 'lease', 'rt_old', r.runtime_id, '[]', 'it needs Xcode 16', 'committed', '2026-12-26T09:00:00Z' from runs r where r.id = '{run}'"
        ),
    )
    .await;
    let moved = agent(&stage, &workstream).await["moved"].clone();
    assert_eq!((&moved["fromDeviceId"], &moved["why"], &moved["at"]), (&json!("rt_old"), &json!("it needs Xcode 16"), &json!("2026-12-26T09:00:00.000Z")), "{moved}");
    stage.close().await;
}
