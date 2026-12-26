mod support;

use std::sync::Arc;

use serde_json::{json, Value};

use support::delegation::{command, kinds, told, Stage};
use support::forge::{engineer, pushed_head, reviewed_on, Forge, Kind, HIGH_RISK_CHANGE};
use support::git::git;
use support::review::{judged, reported, reports, review_lease, run_lease, ticket_to_review, verdict};
use support::worker::{execute, wait_for, HeldBack};

/// A change that the review agent left to a person.
struct Waiting {
    stage: Stage,
    forge: Arc<Forge>,
    workstream: String,
    branch: String,
    head: String,
}

impl Waiting {
    async fn on(forge: Arc<Forge>) -> Option<Waiting> {
        Waiting::ticket(forge, "ptask_a", 12).await
    }

    async fn ticket(forge: Arc<Forge>, ticket: &str, number: i64) -> Option<Waiting> {
        let (mut stage, _) = reviewed_on(forge.clone()).await?;
        let (workstream, review) = ticket_to_review(&mut stage, ticket).await;
        let branch: String = sqlx::query_scalar("select branch from workstreams where id = $1").bind(&workstream).fetch_one(&stage.db).await.unwrap();
        forge.set_change(&stage, number, &branch, "opened");
        let (status, answer) = stage.server.call("GET", &format!("/api/workstreams/{workstream}/change"), None).await;
        assert_eq!(status, 200, "{answer}");
        judged(&mut stage, &review, "approve", "The totals read well.", false).await;
        reported(&stage, "needs_person").await;
        let head = pushed_head(&stage, &branch);
        Some(Waiting { stage, forge, workstream, branch, head })
    }

    async fn decide(&self, decision: &str, head: &str, comments: Option<&str>) -> Value {
        decide(&self.stage, &self.workstream, decision, head, comments).await
    }

    /// The one thing that waits on the user, if anything does.
    async fn item(&self) -> Option<Value> {
        item(&self.stage).await
    }

    fn main(&self) -> String {
        git(&self.stage.database.data_dir().join("source"), &["rev-parse", "main"])
    }
}

async fn decide(stage: &Stage, workstream: &str, decision: &str, head: &str, comments: Option<&str>) -> Value {
    let mut payload = json!({ "workstreamId": workstream, "decision": decision, "head": head });
    if let Some(comments) = comments {
        payload["comments"] = json!(comments);
    }
    let (status, answer) = command(&stage.server, "workstream.review", payload).await;
    assert!(status == 200 || answer["ok"] == false, "{status} {answer}");
    answer
}

async fn item(stage: &Stage) -> Option<Value> {
    let (_, feed) = stage.server.call("GET", "/api/pending", None).await;
    let items = feed["items"].as_array().unwrap();
    assert!(items.len() < 2, "{feed}");
    items.first().cloned()
}

async fn history(stage: &Stage) -> Vec<(String, String, Value)> {
    let (_, feed) = stage.server.call("GET", "/api/pending/handled", None).await;
    let text = |item: &Value, key: &str| item[key].as_str().unwrap().to_string();
    feed["items"].as_array().unwrap().iter().map(|item| (text(item, "kind"), text(item, "decision"), item["note"].clone())).collect()
}

async fn count(stage: &Stage, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&stage.db).await.unwrap()
}

fn entry(kind: &str, decision: &str, note: Value) -> (String, String, Value) {
    (kind.into(), decision.into(), note)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persons_approval_is_on_the_forge_and_merging_stays_a_step_of_its_own() {
    for kind in [Kind::GitLab, Kind::GitHub] {
        let Some(waiting) = Waiting::on(Forge::on(kind)).await else { return };
        let before = waiting.main();
        let item = waiting.item().await.unwrap();
        assert_eq!((&item["kind"], &item["actions"], &item["head"]), (&json!("review"), &json!(["approve", "request_changes"]), &json!(waiting.head)), "{item}");

        let answer = waiting.decide("approve", &waiting.head, None).await;
        assert_eq!((&answer["ok"], &answer["result"]["postedAs"], &answer["result"]["existed"]), (&json!(true), &json!("review"), &json!(false)), "{answer}");
        let again = waiting.decide("approve", &waiting.head, Some("Really.")).await;
        assert_eq!((&again["ok"], &again["result"]["existed"]), (&json!(true), &json!(true)), "{again}");
        assert_eq!(waiting.forge.reviews().len(), 1, "{:?}", waiting.forge.reviews());
        assert_eq!(waiting.main(), before, "an approval merges nothing");

        let ready = waiting.item().await.unwrap();
        assert_eq!((&ready["id"], &ready["kind"], &ready["actions"]), (&item["id"], &json!("ready_to_merge"), &json!(["merge", "request_changes"])), "{ready}");
        assert_eq!((&ready["review"]["person"]["decision"], &ready["review"]["reviewedHead"]), (&json!("approve"), &json!(waiting.head)), "{ready}");
        let outcomes: Vec<(i32, String)> = reports(&waiting.stage).await.into_iter().map(|(episode, outcome, _)| (episode, outcome)).collect();
        assert_eq!(outcomes, [(1, "needs_person".into()), (2, "approved".into())]);
        let told = told(&waiting.stage.db).await;
        assert_eq!(kinds(&told), ["needs_decision", "completed"]);
        assert!(told[1]["text"].as_str().unwrap().contains("approved by a person"), "{told:?}");

        let (_, merged) = command(&waiting.stage.server, "workstream.integrate", json!({ "workstreamId": waiting.workstream })).await;
        assert_eq!(merged["ok"], true, "{merged}");
        assert_eq!(waiting.main(), waiting.head);
        assert_eq!(waiting.item().await, None);
        assert_eq!(history(&waiting.stage).await, [entry("ready_to_merge", "merged", Value::Null), entry("review", "approved", Value::Null)]);
        waiting.stage.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persons_comments_go_back_to_the_engineer_once_and_the_review_starts_over() {
    for kind in [Kind::GitLab, Kind::GitHub] {
        let Some(mut waiting) = Waiting::on(Forge::on(kind)).await else { return };
        let answer = waiting.decide("request_changes", &waiting.head, Some("Round the totals.")).await;
        assert_eq!((&answer["ok"], &answer["result"]["existed"]), (&json!(true), &json!(false)), "{answer}");
        assert_eq!(waiting.item().await, None);
        let again = waiting.decide("request_changes", &waiting.head, Some("Round the totals.")).await;
        assert_eq!((&again["ok"], &again["result"]["existed"]), (&json!(true), &json!(true)), "{again}");
        let other = waiting.decide("request_changes", &waiting.head, Some("Add the tax.")).await;
        assert!(other["error"].as_str().unwrap().contains("back with its engineer"), "{other}");
        let posted = waiting.forge.reviews();
        assert_eq!(posted.len(), 1, "{posted:?}");
        assert!(posted[0]["body"].as_str().unwrap().contains("Round the totals."), "{posted:?}");

        let rework = run_lease(&mut waiting.stage).await;
        let asked = rework["task"]["objective"].as_str().unwrap();
        assert!(asked.contains("A person reviewed") && asked.contains("Round the totals."), "{asked}");
        assert_eq!(count(&waiting.stage, "select count(*) from runs").await, 2);
        assert_eq!(count(&waiting.stage, "select count(*) from delegations where ended_at is null").await, 1, "the work is open again");
        engineer(&mut waiting.stage, &rework).await;
        let review = review_lease(&mut waiting.stage).await;
        verdict(&mut waiting.stage, &review, "approve", "The totals are round.").await;
        wait_for(&waiting.stage.db, "select exists (select 1 from review_handoffs where stage = 'approved')").await;
        let ready = waiting.item().await.unwrap();
        let review = &ready["review"];
        assert_eq!((&ready["kind"], &review["round"], &review["earlierRounds"], &review["person"]), (&json!("ready_to_merge"), &json!(1), &json!([]), &Value::Null), "{ready}");
        assert_eq!(history(&waiting.stage).await, [entry("review", "changes_requested", json!("Round the totals."))]);
        waiting.stage.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_commit_a_person_read_is_approved_and_that_one_can_be_merged() {
    let Some(waiting) = Waiting::on(Forge::on(Kind::GitLab)).await else { return };
    waiting.decide("approve", &waiting.head, None).await;
    let source = waiting.stage.database.data_dir().join("source");
    let branch = format!("refs/heads/{}", waiting.branch);
    let newer = git(&source, &["commit-tree", &format!("{branch}^{{tree}}"), "-p", &branch, "-m", "One more thing"]);
    git(&source, &["update-ref", &branch, &newer]);

    let (_, merge) = command(&waiting.stage.server, "workstream.integrate", json!({ "workstreamId": waiting.workstream })).await;
    assert_eq!(merge["ok"], false, "{merge}");
    let stale = waiting.item().await.unwrap();
    assert_eq!((&stale["actions"], &stale["headMoved"], &stale["head"]), (&json!(["approve", "request_changes"]), &json!(true), &json!(newer)), "{stale}");
    let refused = waiting.decide("approve", "0123456789", None).await;
    assert!(refused["error"].as_str().unwrap().contains(&newer), "{refused}");
    assert_eq!(waiting.item().await.unwrap()["actions"], stale["actions"], "a refusal changes nothing");

    let approved = waiting.decide("approve", &newer, None).await;
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(reports(&waiting.stage).await.len(), 2, "the work was reported as approved before");
    let (_, merge) = command(&waiting.stage.server, "workstream.integrate", json!({ "workstreamId": waiting.workstream })).await;
    assert_eq!(merge["ok"], true, "{merge}");
    assert_eq!(waiting.main(), newer);
    waiting.stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_account_that_opened_the_change_leaves_a_comment_instead() {
    for kind in [Kind::GitLab, Kind::GitHub] {
        let Some(waiting) = Waiting::ticket(Forge::of_its_author(kind), "ptask_a", 12).await else { return };
        let answer = waiting.decide("approve", &waiting.head, None).await;
        assert_eq!((&answer["ok"], &answer["result"]["postedAs"]), (&json!(true), &json!("comment")), "{answer}");
        assert!(waiting.forge.reviews()[0]["body"].as_str().unwrap().starts_with("Approved in Autopilot."), "{:?}", waiting.forge.reviews());
        assert_eq!(waiting.item().await.unwrap()["kind"], "ready_to_merge");
        waiting.stage.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_high_risk_change_is_decided_by_a_person_and_a_closed_one_by_nobody() {
    let Some(waiting) = Waiting::ticket(Forge::on(Kind::GitLab), "ptask_b", HIGH_RISK_CHANGE).await else { return };
    let empty = waiting.decide("request_changes", &waiting.head, None).await;
    assert_eq!(empty["ok"], false, "{empty}");
    let approved = waiting.decide("approve", &waiting.head, Some("I checked the login.")).await;
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(waiting.item().await.unwrap()["kind"], "ready_to_merge");

    waiting.forge.set_change(&waiting.stage, HIGH_RISK_CHANGE, &waiting.branch, "closed");
    let late = waiting.decide("request_changes", &waiting.head, Some("One thing.")).await;
    assert_eq!(late["error"], "This change request is closed.", "{late}");
    assert_eq!(waiting.item().await, None, "reading it told that it is closed");
    waiting.stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_that_a_crash_kept_from_the_engineer_reach_them_once() {
    let Some(waiting) = Waiting::on(Forge::on(Kind::GitHub)).await else { return };
    let Waiting { stage, workstream, head, forge, .. } = waiting;
    let held = HeldBack::events(&stage.db, "run.queued").await;
    let request = json!({ "type": "workstream.review", "payload": { "workstreamId": workstream, "decision": "request_changes", "head": head, "comments": "Round the totals." } });
    let (http, url) = (stage.server.http.clone(), format!("{}/api/commands", stage.server.base));
    let asking = tokio::spawn(async move { http.post(url).bearer_auth(support::TOKEN).json(&request).send().await.is_ok() });
    let mut stage = stage.killed_at(held).await;
    assert!(!asking.await.unwrap(), "nobody was told that it worked");
    let rework = run_lease(&mut stage).await;
    assert!(rework["task"]["objective"].as_str().unwrap().contains("Round the totals."), "{rework}");
    let again = decide(&stage, &workstream, "request_changes", &head, Some("Round the totals.")).await;
    assert_eq!(again["result"]["existed"], true, "{again}");
    assert_eq!((count(&stage, "select count(*) from runs").await, forge.reviews().len()), (2, 1));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_wait_for_a_question_that_is_being_answered_and_go_out_once() {
    let Some(waiting) = Waiting::on(Forge::on(Kind::GitLab)).await else { return };
    let question = format!("insert into runs (id, task_id, workstream_id, adapter, status, mode) select 'run_asked', task_id, workstream_id, 'scripted', 'running', 'question' from runs where workstream_id = '{}'", waiting.workstream);
    execute(&waiting.stage.db, &question).await;
    let answer = waiting.decide("request_changes", &waiting.head, Some("Round the totals.")).await;
    assert_eq!(answer["ok"], true, "{answer}");
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    assert_eq!(count(&waiting.stage, "select count(*) from events where type = 'user.message'").await, 1, "the sweep does not send them again");
    let mut stage = waiting.stage;
    execute(&stage.db, "update runs set status = 'completed', finished_at = now() where id = 'run_asked'").await;
    let rework = run_lease(&mut stage).await;
    assert!(rework["task"]["objective"].as_str().unwrap().contains("Round the totals."), "{rework}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_is_in_review_or_never_was_is_not_decided() {
    let Some((mut stage, _)) = reviewed_on(Arc::default()).await else { return };
    let (workstream, _) = ticket_to_review(&mut stage, "ptask_a").await;
    let early = decide(&stage, &workstream, "approve", "abc", None).await;
    assert!(early["error"].as_str().unwrap().contains("still in review"), "{early}");
    let unknown = decide(&stage, "ws_nowhere", "approve", "abc", None).await;
    assert!(unknown["error"].as_str().unwrap().contains("did not go through review"), "{unknown}");
    stage.close().await;
}
