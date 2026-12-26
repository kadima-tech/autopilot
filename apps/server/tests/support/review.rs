use serde_json::{json, Value};

use super::delegation::{delegate, free, prompt, Stage};
use super::forge::engineer;
use super::worker::{fence, wait_for, with};

pub const OPEN: &str = "('opening','reviewing','returning')";

/// Delegates a ticket and ends the turn that did, so the project manager can be woken from here on.
pub async fn hand_over(stage: &Stage, ticket: &str) -> (String, String) {
    let ids = delegate(&stage.server, &stage.db, ticket).await;
    free(&stage.db).await;
    ids
}

/// The next lease of an engineer or a reviewer; a project manager's turn is not one.
pub async fn work_lease(stage: &mut Stage) -> Value {
    loop {
        stage.worker.received.clear();
        let lease = stage.worker.until(Some("lease")).await;
        assert_ne!(lease["purpose"], "planning", "the project manager was woken too early: {}", prompt(&lease));
        if lease.get("chat").is_none_or(|chat| chat["surface"] != "planning") {
            return lease;
        }
    }
}

pub fn is_review(lease: &Value) -> bool {
    lease["runId"].as_str().unwrap().starts_with("nturn_")
}

pub async fn run_lease(stage: &mut Stage) -> Value {
    let lease = work_lease(stage).await;
    assert!(!is_review(&lease), "an engineer was expected: {lease}");
    lease
}

pub async fn review_lease(stage: &mut Stage) -> Value {
    let lease = work_lease(stage).await;
    assert!(is_review(&lease), "a reviewer was expected: {lease}");
    lease
}

pub async fn verdict(stage: &mut Stage, lease: &Value, outcome: &str, summary: &str) {
    judged(stage, lease, outcome, summary, true).await;
}

pub async fn judged(stage: &mut Stage, lease: &Value, outcome: &str, summary: &str, app_ran: bool) {
    let output = json!({ "outcome": outcome, "summary": summary, "comments": [], "appRunPassed": app_ran });
    stage.worker.send(with(&fence(lease), json!({ "type": "complete", "status": "completed", "summary": summary, "output": output }))).await;
}

pub async fn crash(stage: &mut Stage, lease: &Value) {
    stage.worker.send(with(&fence(lease), json!({ "type": "complete", "status": "failed", "error": "The harness exited with code 137" }))).await;
}

/// Delegates the ticket and takes it to its first review.
pub async fn to_review(stage: &mut Stage) -> (String, Value) {
    ticket_to_review(stage, "ptask_a").await
}

pub async fn ticket_to_review(stage: &mut Stage, ticket: &str) -> (String, Value) {
    let (workstream, _) = hand_over(stage, ticket).await;
    let run = run_lease(stage).await;
    engineer(stage, &run).await;
    let review = review_lease(stage).await;
    assert_eq!(reports(stage).await, [], "nothing is reported before the verdict");
    (workstream, review)
}

pub async fn reports(stage: &Stage) -> Vec<(i32, String, String)> {
    sqlx::query_as("select episode, outcome, summary from agent_reports order by created_at").fetch_all(&stage.db).await.unwrap()
}

pub async fn reported(stage: &Stage, outcome: &str) {
    wait_for(&stage.db, "select exists (select 1 from agent_reports)").await;
    let reports = reports(stage).await;
    assert_eq!(reports.iter().map(|(episode, outcome, _)| (*episode, outcome.as_str())).collect::<Vec<_>>(), [(1, outcome)], "{reports:?}");
}

/// The workstream's timeline says what the review did.
pub async fn noted(stage: &Stage, workstream: &str, action: &str) {
    wait_for(&stage.db, &format!("select exists (select 1 from events where workstream_id = '{workstream}' and type = 'review.automated' and payload->>'action' = '{action}')")).await;
}
