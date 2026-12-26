mod support;

use serde_json::{json, Value};

use support::delegation::{command, prompt, Stage};
use support::forge::reviewed;
use support::review::{crash, reports, review_lease, run_lease, to_review, verdict};
use support::worker::{fence, wait_for, with, SETTLE};

async fn say(stage: &Stage, workstream: &str, text: &str, more: Value) -> Value {
    let (status, answer) = command(&stage.server, "workstream.message", with(&json!({ "workstreamId": workstream, "text": text }), more)).await;
    assert_eq!(status, 200, "{answer}");
    answer
}

async fn refused(stage: &Stage, workstream: &str, to: &str) -> String {
    let (status, answer) = command(&stage.server, "workstream.message", json!({ "workstreamId": workstream, "text": "One more thing", "to": to })).await;
    assert_eq!((status, &answer["ok"]), (400, &json!(false)), "{answer}");
    answer["error"].as_str().unwrap().to_owned()
}

async fn agents(stage: &Stage, workstream: &str) -> Vec<Value> {
    let (status, group) = stage.server.call("GET", &format!("/api/workstreams/{workstream}/agents"), None).await;
    assert_eq!(status, 200, "{group}");
    group["agents"].as_array().unwrap().clone()
}

async fn owed(stage: &Stage) -> i64 {
    sqlx::query_scalar("select count(*) from owed_messages").fetch_one(&stage.db).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_engineer_and_the_reviewer_are_one_group_and_each_can_be_named() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = to_review(&mut stage).await;
    let turn = review["runId"].as_str().unwrap().to_string();
    let group = agents(&stage, &workstream).await;
    assert_eq!(group.iter().map(|agent| agent["role"].as_str().unwrap()).collect::<Vec<_>>(), ["Engineering", "Review"], "{group:?}");
    assert_eq!((&group[1]["turnId"], &group[1]["state"], &group[1]["refusesMessages"]), (&json!(turn), &json!("running"), &Value::Null), "{group:?}");
    let reviewer = group[1]["workstreamId"].as_str().unwrap().to_string();
    assert_eq!(agents(&stage, &reviewer).await, group, "the group is the same from either end");
    assert_eq!(group[0]["next"], json!([{ "workstreamId": reviewer, "relation": "next" }]));

    let to_reviewer = say(&stage, &workstream, "Look at the tax rounding too", json!({ "to": turn })).await;
    assert_eq!((&to_reviewer["ok"], &to_reviewer["result"]["to"]["workstreamId"]), (&json!(true), &json!(reviewer)), "{to_reviewer}");
    let at: Vec<String> = sqlx::query_scalar("select workstream_id from events where type = 'user.message' and payload->>'text' like 'Look at%'").fetch_all(&stage.db).await.unwrap();
    assert_eq!(at, std::slice::from_ref(&reviewer), "the engineer is not told");

    verdict(&mut stage, &review, "approve", "The totals are right.").await;
    let again = review_lease(&mut stage).await;
    assert_eq!(again["runId"], json!(turn), "the same turn takes another pass");
    let asked = prompt(&again);
    assert!(asked.contains("> Look at the tax rounding too") && asked.contains("The totals are right."), "{asked}");
    assert_eq!((reports(&stage).await, owed(&stage).await), (vec![], 0), "the first answer does not count");
    verdict(&mut stage, &again, "approve", "The rounding is right too.").await;
    wait_for(&stage.db, "select exists (select 1 from agent_reports)").await;
    let reports = reports(&stage).await;
    assert!(reports.len() == 1 && reports[0].2.contains("The rounding is right too."), "{reports:?}");

    assert!(refused(&stage, &workstream, &turn).await.contains("turn is over"));
    assert!(agents(&stage, &workstream).await[1]["refusesMessages"].is_string());
    assert!(refused(&stage, &workstream, "run_elsewhere").await.contains("run_elsewhere"));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_a_run_starts_work_only_where_that_run_is() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = to_review(&mut stage).await;
    let run: String = sqlx::query_scalar("select id from runs").fetch_one(&stage.db).await.unwrap();
    let reviewer: String = sqlx::query_scalar("select step_workstream_id from node_turns where id = $1").bind(review["runId"].as_str()).fetch_one(&stage.db).await.unwrap();
    let sent = say(&stage, &reviewer, "Add the tax", json!({ "to": run })).await;
    assert_eq!(sent["result"]["to"]["workstreamId"], json!(workstream), "{sent}");
    let lease = run_lease(&mut stage).await;
    let on: String = sqlx::query_scalar("select workstream_id from runs where id = $1").bind(lease["runId"].as_str()).fetch_one(&stage.db).await.unwrap();
    assert!(on == workstream && prompt(&lease).contains("Add the tax"), "{lease}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupting_message_stops_the_reviewer_who_goes_on_with_it() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = to_review(&mut stage).await;
    let sent = say(&stage, &workstream, "Stop, look at the tax first", json!({ "to": review["runId"], "interrupt": true })).await;
    assert_eq!(sent["result"]["interrupted"], json!(true), "{sent}");
    let cancel = stage.worker.until(Some("cancel")).await;
    assert_eq!(cancel["runId"], review["runId"]);
    stage.worker.send(with(&fence(&review), json!({ "type": "complete", "status": "cancelled" }))).await;
    let again = review_lease(&mut stage).await;
    assert_eq!(again["runId"], review["runId"]);
    assert!(prompt(&again).contains("> Stop, look at the tax first"), "{}", prompt(&again));
    assert_eq!(reports(&stage).await, []);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_a_reviewer_that_breaks_off_reaches_the_next_try() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = to_review(&mut stage).await;
    say(&stage, &workstream, "Look at the tax", json!({ "to": review["runId"] })).await;
    crash(&mut stage, &review).await;
    let next = review_lease(&mut stage).await;
    assert_ne!(next["runId"], review["runId"]);
    assert!(prompt(&next).contains("> Look at the tax"), "{}", prompt(&next));

    say(&stage, &workstream, "And the discount", json!({ "to": next["runId"] })).await;
    let mut stage = stage.restart().await;
    let last = review_lease(&mut stage).await;
    let asked = prompt(&last);
    assert!(asked.contains("> Look at the tax") && asked.contains("> And the discount"), "{asked}");
    stage.worker.listen(SETTLE).await;
    assert_eq!(owed(&stage).await, 0);
    stage.close().await;
}
