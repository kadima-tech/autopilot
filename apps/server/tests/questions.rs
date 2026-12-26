mod support;

use std::sync::Arc;

use serde_json::{json, Value};

use support::delegation::{command, delegate, finish, stage, Stage};
use support::forge::{engineer, reviewed_on};
use support::review::{hand_over, reports, review_lease, run_lease, work_lease};
use support::start_with;
use support::worker::{lease_token, run_tool, wait_for, HeldBack};

fn device() -> Value {
    json!({
        "question": "Test the camera on what?",
        "detail": "The emulator has no real camera.",
        "options": [{ "title": "Emulator", "detail": "Quick, with a fake picture" }, { "title": "Physical device" }],
    })
}

async fn ask(stage: &Stage, lease: &Value, question: Value) -> String {
    let asked = run_tool(&stage.server, lease_token(lease), "ask_user", question).await.unwrap();
    assert_eq!(asked["status"], "pending", "{asked}");
    asked["questionId"].as_str().unwrap().to_string()
}

async fn read(stage: &Stage, lease: &Value, id: &str) -> Result<Value, String> {
    run_tool(&stage.server, lease_token(lease), "read_answer", json!({ "questionId": id })).await
}

async fn resolve(stage: &Stage, id: &str, answer: Value) -> Value {
    let mut payload = json!({ "approvalId": id, "decision": "approved" });
    payload.as_object_mut().unwrap().extend(answer.as_object().unwrap().clone());
    command(&stage.server, "approval.resolve", payload).await.1
}

async fn feed(stage: &Stage, path: &str) -> Vec<Value> {
    stage.server.call("GET", path, None).await.1["items"].as_array().unwrap().clone()
}

async fn count(stage: &Stage, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&stage.db).await.unwrap()
}

const MESSAGES: &str = "select count(*) from events where type = 'user.message'";
const RUNS: &str = "select count(*) from runs";

#[tokio::test(flavor = "multi_thread")]
async fn an_option_chosen_in_the_feed_reaches_the_run_that_asked() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    let alone = run_tool(&stage.server, lease_token(&lease), "ask_user", json!({ "question": "Go on?", "options": [{ "title": "Yes" }] })).await;
    assert!(alone.as_ref().unwrap_err().contains("at least two"), "{alone:?}");
    let id = ask(&stage, &lease, device()).await;
    assert_eq!(ask(&stage, &lease, device()).await, id, "the same question is not asked twice");

    let waiting = feed(&stage, "/api/pending").await;
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    let item = &waiting[0];
    assert_eq!((&item["kind"], &item["title"], &item["actions"]), (&json!("question"), &device()["question"], &json!(["choose", "answer"])), "{item}");
    assert_eq!(item["options"], json!([{ "number": 1, "title": "Emulator", "detail": "Quick, with a fake picture" }, { "number": 2, "title": "Physical device", "detail": "" }]));
    assert_eq!((&item["detail"], &item["links"]["approvalId"], &item["links"]["runId"]), (&device()["detail"], &json!(id), &json!(run)), "{item}");

    for (answer, why) in [(json!({}), "Choose one"), (json!({ "option": 3 }), "choose 1 to 2"), (json!({ "option": 1, "remember": true }), "each time")] {
        let refused = resolve(&stage, &id, answer).await;
        assert!(refused["error"].as_str().unwrap().contains(why), "{refused}");
    }
    let answered = resolve(&stage, &id, json!({ "option": 2, "note": "The Pixel on my desk." })).await;
    assert_eq!(answered["ok"], true, "{answered}");
    assert_eq!(resolve(&stage, &id, json!({ "option": 1 })).await["ok"], false, "it is answered once");

    for _ in 0..2 {
        let answer = read(&stage, &lease, &id).await.unwrap();
        assert_eq!((&answer["status"], &answer["option"], &answer["note"]), (&json!("answered"), &json!(2), &json!("The Pixel on my desk.")), "{answer}");
        assert!(answer["message"].as_str().unwrap().contains("option 2: Physical device"), "{answer}");
    }
    assert_eq!(feed(&stage, "/api/pending").await, Vec::<Value>::new());
    let handled = feed(&stage, "/api/pending/handled").await;
    assert_eq!((&handled[0]["decision"], &handled[0]["outcome"], &handled[0]["note"]), (&json!("answered"), &json!("Answered: Physical device"), &json!("The Pixel on my desk.")), "{handled:?}");
    let told: Value = sqlx::query_scalar("select payload from events where type = 'approval.resolved'").fetch_one(&stage.db).await.unwrap();
    assert_eq!((&told["option"], &told["answer"]), (&json!(2), &json!("Physical device")), "{told}");

    finish(&mut stage.worker, &lease, "completed", None).await;
    wait_for(&stage.db, "select exists (select 1 from agent_reports)").await;
    assert_eq!((count(&stage, MESSAGES).await, count(&stage, RUNS).await), (0, 1), "the run had its answer, so no message brings it again");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_a_crash_caught_reaches_the_run_that_still_works() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    let id = ask(&stage, &lease, json!({ "question": "What is the shop called?" })).await;
    assert_eq!(feed(&stage, "/api/pending").await[0]["actions"], json!(["answer"]));
    assert_eq!(resolve(&stage, &id, json!({ "note": "Corner Shop" })).await["ok"], true);
    let Stage { database, server, db, mut worker, envs } = stage;
    drop(server);
    worker.until(None).await;
    let server = start_with(&database.data_dir(), &database.url, &[]).await;
    let stage = Stage { database, server, db, worker, envs };
    let answer = read(&stage, &lease, &id).await.unwrap();
    assert_eq!(answer["message"], "The user answered: Corner Shop");
    assert_eq!((count(&stage, MESSAGES).await, count(&stage, RUNS).await), (0, 1));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_after_the_run_ended_starts_the_next_one_once_whenever_the_server_dies() {
    let Some((mut stage, _)) = reviewed_on(Arc::default()).await else { return };
    let (workstream, _) = hand_over(&stage, "ptask_a").await;
    let lease = work_lease(&mut stage).await;
    let id = ask(&stage, &lease, device()).await;
    engineer(&mut stage, &lease).await;
    wait_for(&stage.db, "select exists (select 1 from events where type = 'run.completed')").await;
    assert_eq!(count(&stage, "select count(*) from review_handoffs").await, 0, "work with an open question is not reviewed yet");
    assert_eq!(count(&stage, "select count(*) from delegations where ended_at is null and run_id is null").await, 1, "it goes on when the answer comes");
    assert!(read(&stage, &lease, &id).await.is_err(), "the run is over");

    let held = HeldBack::events(&stage.db, "approval.resolved").await;
    let request = json!({ "type": "approval.resolve", "payload": { "approvalId": id, "decision": "approved", "option": 2 } });
    let (http, url) = (stage.server.http.clone(), format!("{}/api/commands", stage.server.base));
    let asking = tokio::spawn(async move { http.post(url).bearer_auth(support::TOKEN).json(&request).send().await.is_ok() });
    let stage = stage.killed_at(held).await;
    assert!(!asking.await.unwrap(), "nobody was told that it was stored");
    assert_eq!(feed(&stage, "/api/pending").await[0]["kind"], "question", "the question still waits");
    assert_eq!(count(&stage, "select count(*) from delegations where ended_at is null").await, 1, "a restart does not end what waits for an answer");

    let held = HeldBack::events(&stage.db, "user.message").await;
    assert_eq!(resolve(&stage, &id, json!({ "option": 2 })).await["ok"], true);
    let mut stage = stage.killed_at(held).await;
    let next = run_lease(&mut stage).await;
    let told = next["task"]["objective"].as_str().unwrap();
    assert!(told.contains("You asked: Test the camera on what?") && told.contains("option 2: Physical device"), "{told}");
    let mut stage = stage.restart_after("").await;
    let again = run_lease(&mut stage).await;
    assert_eq!((&again["runId"], &again["workstreamId"]), (&next["runId"], &json!(workstream)), "{again}");
    assert_eq!((count(&stage, MESSAGES).await, count(&stage, RUNS).await), (1, 2));

    engineer(&mut stage, &again).await;
    review_lease(&mut stage).await;
    assert!(reports(&stage).await.is_empty(), "the work is in review now");
    assert_eq!(count(&stage, MESSAGES).await, 1);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_goes_away_with_the_work_that_asked_it() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    let id = ask(&stage, &lease, device()).await;
    let other = ask(&stage, &lease, json!({ "question": "Which name?" })).await;
    assert_eq!(resolve(&stage, &other, json!({ "note": "Corner Shop" })).await["ok"], true);
    let (_, stopped) = command(&stage.server, "run.cancel", json!({ "runId": run })).await;
    assert_eq!(stopped["ok"], true, "{stopped}");
    assert_eq!(feed(&stage, "/api/pending").await, Vec::<Value>::new());
    assert_eq!(resolve(&stage, &id, json!({ "option": 1 })).await["ok"], false);
    assert!(read(&stage, &lease, &other).await.is_err());
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    assert_eq!(count(&stage, RUNS).await, 1, "a stop holds the answer that nobody read");
    assert_eq!(count(&stage, "select count(*) from owed_messages where held").await, 1);

    let (workstream, run) = delegate(&stage.server, &stage.db, "ptask_b").await;
    let lease = stage.lease_of(&run).await;
    let id = ask(&stage, &lease, device()).await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    wait_for(&stage.db, "select exists (select 1 from events where type = 'run.completed')").await;
    assert_eq!(reports(&stage).await.len(), 1, "only the stop was reported");
    assert_eq!(feed(&stage, "/api/pending").await.len(), 1);
    let (_, closed) = command(&stage.server, "workstream.archive", json!({ "workstreamId": workstream })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    assert_eq!(reports(&stage).await.last().map(|(_, outcome, _)| outcome.clone()).as_deref(), Some("cancelled"));
    assert_eq!(feed(&stage, "/api/pending").await, Vec::<Value>::new());
    assert_eq!(resolve(&stage, &id, json!({ "option": 1 })).await["ok"], false);
    stage.close().await;
}
