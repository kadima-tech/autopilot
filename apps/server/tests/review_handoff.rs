mod support;

use std::path::Path;

use serde_json::{json, Value};

use support::delegation::{act, command, delegate, end_turn, finish, free, kinds, next_turn, prompt, stage, stage_with, told, Stage};
use support::git::commit;
use support::worker::{execute, fence, wait_for, with, SETTLE};

const FORGE_REMOTE: &str = "https://gitlab.example.test/acme/app.git";
const OPEN: &str = "('opening','reviewing','returning')";
/// The change of `ptask_b`, "Fix the login", touches authentication.
const HIGH_RISK_CHANGE: i64 = 13;

fn gitlab(method: &str, target: &str, body: &str) -> (u16, String) {
    let path = target.split('?').next().unwrap_or(target);
    let merge_request = |iid: i64| json!({ "iid": iid, "web_url": format!("https://gitlab.example.test/acme/app/-/merge_requests/{iid}"), "state": "opened", "source_branch": "autopilot/work" }).to_string();
    let diff = |path: &str| json!([{ "old_path": path, "new_path": path, "diff": "@@ -0,0 +1 @@\n+It adds up\n" }]).to_string();
    match (method, path) {
        ("GET", "/api/v4/user") => (200, json!({ "id": 7, "username": "stub-user" }).to_string()),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests") if body.contains("Fix the menu") => (422, json!({ "message": "The menu is locked" }).to_string()),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests") => (201, merge_request(if body.contains("Fix the login") { HIGH_RISK_CHANGE } else { 12 })),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/12/diffs") => (200, diff("notes.md")),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/13/diffs") => (200, diff("src/auth/login.ts")),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests/12/notes" | "/api/v4/projects/acme%2Fapp/merge_requests/13/notes") => (201, json!({ "id": 1 }).to_string()),
        _ => (404, json!({ "message": "404 Not found" }).to_string()),
    }
}

/// A delegating project on a stub of GitLab whose workflow sends Engineering's changes to Review and its comments back.
async fn reviewed() -> Option<(Stage, support::http_stub::Stub)> {
    let stub = support::http_stub::serve(gitlab).await;
    let url = stub.url();
    let stage = stage_with(|data_dir: &Path| {
        let instead_of = format!("url.{}.insteadOf", data_dir.join("source").display());
        [
            ("GITLAB_HOST", url.as_str()),
            ("GITLAB_TOKEN", "stub-token"),
            ("GL_TOKEN", ""),
            ("GITHUB_TOKEN", ""),
            ("GH_TOKEN", ""),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", instead_of.as_str()),
            ("GIT_CONFIG_VALUE_0", FORGE_REMOTE),
            ("AUTOPILOT_CHANGE_SYNC_MS", "0"),
            ("CI_RESPONDER_POLL_MS", "0"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .to_vec()
    })
    .await?;
    execute(&stage.db, &format!("update repos set remote_url = '{FORGE_REMOTE}' where id = 'repo_del'")).await;
    let workflow = json!(autopilot_contracts::project_workflow::new_project_workflow());
    sqlx::query("update projects set configuration = configuration || jsonb_build_object('workflow', $1::jsonb)").bind(workflow).execute(&stage.db).await.unwrap();
    Some((stage, stub))
}

/// Delegates a ticket and ends the turn that did, so the project manager can be woken from here on.
async fn hand_over(stage: &Stage, ticket: &str) -> (String, String) {
    let ids = delegate(&stage.server, &stage.db, ticket).await;
    free(&stage.db).await;
    ids
}

/// The next lease of an engineer or a reviewer; a project manager's turn is not one.
async fn work_lease(stage: &mut Stage) -> Value {
    loop {
        stage.worker.received.clear();
        let lease = stage.worker.until(Some("lease")).await;
        assert_ne!(lease["purpose"], "planning", "the project manager was woken too early: {}", prompt(&lease));
        if lease.get("chat").is_none_or(|chat| chat["surface"] != "planning") {
            return lease;
        }
    }
}

fn is_review(lease: &Value) -> bool {
    lease["runId"].as_str().unwrap().starts_with("nturn_")
}

async fn run_lease(stage: &mut Stage) -> Value {
    let lease = work_lease(stage).await;
    assert!(!is_review(&lease), "an engineer was expected: {lease}");
    lease
}

async fn review_lease(stage: &mut Stage) -> Value {
    let lease = work_lease(stage).await;
    assert!(is_review(&lease), "a reviewer was expected: {lease}");
    lease
}

/// Commits something new on the run's branch and completes it.
async fn engineer(stage: &mut Stage, lease: &Value) {
    let home = std::path::PathBuf::from(lease["workspace"]["path"].as_str().unwrap());
    commit(&home, "notes.md", &format!("Made by {}\n", lease["runId"].as_str().unwrap()), "Make it add up");
    finish(&mut stage.worker, lease, "completed", None).await;
}

async fn verdict(stage: &mut Stage, lease: &Value, outcome: &str, summary: &str) {
    judged(stage, lease, outcome, summary, true).await;
}

async fn judged(stage: &mut Stage, lease: &Value, outcome: &str, summary: &str, app_ran: bool) {
    let output = json!({ "outcome": outcome, "summary": summary, "comments": [], "appRunPassed": app_ran });
    stage.worker.send(with(&fence(lease), json!({ "type": "complete", "status": "completed", "summary": summary, "output": output }))).await;
}

async fn crash(stage: &mut Stage, lease: &Value) {
    stage.worker.send(with(&fence(lease), json!({ "type": "complete", "status": "failed", "error": "The harness exited with code 137" }))).await;
}

/// Delegates the ticket and takes it to its first review.
async fn to_review(stage: &mut Stage) -> (String, Value) {
    ticket_to_review(stage, "ptask_a").await
}

async fn ticket_to_review(stage: &mut Stage, ticket: &str) -> (String, Value) {
    let (workstream, _) = hand_over(stage, ticket).await;
    let run = run_lease(stage).await;
    engineer(stage, &run).await;
    let review = review_lease(stage).await;
    assert_eq!(reports(stage).await, [], "nothing is reported before the verdict");
    (workstream, review)
}

async fn reports(stage: &Stage) -> Vec<(i32, String, String)> {
    sqlx::query_as("select episode, outcome, summary from agent_reports order by created_at").fetch_all(&stage.db).await.unwrap()
}

async fn reported(stage: &Stage, outcome: &str) {
    wait_for(&stage.db, "select exists (select 1 from agent_reports)").await;
    let reports = reports(stage).await;
    assert_eq!(reports.iter().map(|(episode, outcome, _)| (*episode, outcome.as_str())).collect::<Vec<_>>(), [(1, outcome)], "{reports:?}");
}

/// The workstream's timeline says what the review did.
async fn noted(stage: &Stage, workstream: &str, action: &str) {
    wait_for(&stage.db, &format!("select exists (select 1 from events where workstream_id = '{workstream}' and type = 'review.automated' and payload->>'action' = '{action}')")).await;
}

/// The one turn the project manager is woken for, and that nothing follows it.
async fn woken_once(mut stage: Stage, says: &[&str]) {
    let turn = next_turn(&mut stage.worker).await;
    let said = prompt(&turn);
    for part in says {
        assert!(said.contains(part), "{part} is missing in {said}");
    }
    end_turn(&mut stage.worker, &turn, "completed", "I have read it.").await;
    wait_for(&stage.db, "select not exists (select 1 from agent_reports where handled_at is null)").await;
    stage.worker.listen(std::time::Duration::from_secs(5)).await;
    assert_eq!((stage.turns().await, reports(&stage).await.len(), told(&stage.db).await.len()), (1, 1, 1));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_is_reported_once_when_its_review_approves_it() {
    let Some((mut stage, stub)) = reviewed().await else { return };
    let (_, review) = to_review(&mut stage).await;
    stage.worker.listen(std::time::Duration::from_secs(6)).await;
    assert_eq!(stage.turns().await, 0, "the project manager sleeps while the change is in review");
    verdict(&mut stage, &review, "approve", "The totals are right.").await;
    reported(&stage, "approved").await;
    let told = told(&stage.db).await;
    assert_eq!(kinds(&told), ["completed"]);
    assert!(told[0]["text"].as_str().unwrap().contains("approved after 1 round"), "{told:?}");
    assert!(!stub.received().iter().any(|call| call["target"].as_str().unwrap().ends_with("/merge")), "an approval merges nothing");
    let (status, listed) = stage.server.call("GET", "/api/projects/proj_del/delegations", None).await;
    assert_eq!(status, 200);
    let review = &listed["delegations"][0]["review"];
    assert_eq!((&review["stage"], &review["round"], &review["maxRounds"]), (&json!("approved"), &json!(1), &json!(3)), "{listed}");
    woken_once(stage, &["\"outcome\": \"approved\"", "The totals are right.", "The totals add up now."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requested_changes_go_back_to_the_engineer_and_only_the_approval_is_reported() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = to_review(&mut stage).await;
    verdict(&mut stage, &review, "request_changes", "The tax is missing.").await;
    let rework = run_lease(&mut stage).await;
    let asked = rework["task"]["objective"].as_str().unwrap();
    assert!(asked.contains("The tax is missing.") && asked.contains("round 1 of 3"), "{asked}");
    let on: String = sqlx::query_scalar("select workstream_id from runs where id = $1").bind(rework["runId"].as_str()).fetch_one(&stage.db).await.unwrap();
    assert_eq!(on, workstream);
    engineer(&mut stage, &rework).await;
    let second = review_lease(&mut stage).await;
    assert_eq!(reports(&stage).await, []);
    verdict(&mut stage, &second, "approve", "The tax is in.").await;
    reported(&stage, "approved").await;
    let rounds: Vec<(i32, String)> = sqlx::query_as("select round, stage from review_handoffs order by created_at").fetch_all(&stage.db).await.unwrap();
    assert_eq!(rounds, [(1, "returned".into()), (2, "approved".into())]);
    woken_once(stage, &["\"outcome\": \"approved\"", "The tax is in."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn three_rounds_without_an_approval_end_the_work() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (_, mut review) = to_review(&mut stage).await;
    for round in 1..=3 {
        verdict(&mut stage, &review, "request_changes", &format!("Still wrong, {round}.")).await;
        if round < 3 {
            assert_eq!(reports(&stage).await, []);
            let rework = run_lease(&mut stage).await;
            engineer(&mut stage, &rework).await;
            review = review_lease(&mut stage).await;
        }
    }
    reported(&stage, "out_of_rounds").await;
    let runs: i64 = sqlx::query_scalar("select count(*) from runs").fetch_one(&stage.db).await.unwrap();
    assert_eq!(runs, 3, "the engineer is not sent back after the last round");
    woken_once(stage, &["\"outcome\": \"out_of_rounds\"", "Still wrong, 3."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_cannot_decide_leaves_the_change_to_a_person() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = to_review(&mut stage).await;
    verdict(&mut stage, &review, "blocked", "The staging database is out of reach.").await;
    reported(&stage, "needs_person").await;
    noted(&stage, &workstream, "blocked_on_access").await;
    assert_eq!(kinds(&told(&stage.db).await), ["needs_decision"]);
    woken_once(stage, &["\"outcome\": \"needs_person\"", "The staging database is out of reach."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_high_risk_change_is_reviewed_reworked_and_then_handed_to_a_person() {
    let Some((mut stage, stub)) = reviewed().await else { return };
    let (workstream, review) = ticket_to_review(&mut stage, "ptask_b").await;
    assert!(review["task"]["objective"].as_str().unwrap().contains("This change is high risk"), "{review}");
    verdict(&mut stage, &review, "request_changes", "The session never expires.").await;
    let rework = run_lease(&mut stage).await;
    assert!(rework["task"]["objective"].as_str().unwrap().contains("The session never expires."));
    engineer(&mut stage, &rework).await;
    let second = review_lease(&mut stage).await;
    assert_eq!(reports(&stage).await, [], "requested changes are not reported");
    verdict(&mut stage, &second, "approve", "Sessions end after an hour now.").await;
    reported(&stage, "needs_person").await;

    let told = told(&stage.db).await;
    assert_eq!(kinds(&told), ["needs_decision"]);
    assert!(told[0]["text"].as_str().unwrap().contains("needs your review after 2 rounds of review"), "{told:?}");
    let (_, listed) = stage.server.call("GET", "/api/projects/proj_del/delegations", None).await;
    let review = &listed["delegations"][0]["review"];
    assert_eq!((&review["stage"], &review["round"]), (&json!("needs_person"), &json!(2)), "{listed}");
    assert!(review["summary"].as_str().unwrap().contains("Sessions end after an hour now."), "{listed}");
    let earlier = review["earlierRounds"].as_array().unwrap();
    assert_eq!(earlier.len(), 1, "{listed}");
    assert_eq!((&earlier[0]["round"], &earlier[0]["summary"]), (&json!(1), &json!("The session never expires.")));
    noted(&stage, &workstream, "needs_person").await;
    assert!(!stub.received().iter().any(|call| call["target"].as_str().unwrap().ends_with("/merge")), "nothing is merged");
    woken_once(stage, &["\"outcome\": \"needs_person\"", "because it is high risk", "Sessions end after an hour now.", "- Round 1 asked for changes: The session never expires."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_high_risk_change_can_run_out_of_rounds_too() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    execute(&stage.db, "update projects set configuration = jsonb_set(configuration, '{workflow,nodes}', (select jsonb_agg(case when node->>'id' = 'review' then node || '{\"config\":{\"max-rounds\":1}}' else node end) from jsonb_array_elements(configuration#>'{workflow,nodes}') node))").await;
    let (_, review) = ticket_to_review(&mut stage, "ptask_b").await;
    verdict(&mut stage, &review, "request_changes", "The session never expires.").await;
    reported(&stage, "out_of_rounds").await;
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_without_running_the_app_is_handed_to_a_person() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (_, review) = to_review(&mut stage).await;
    judged(&mut stage, &review, "approve", "The totals read well.", false).await;
    reported(&stage, "needs_person").await;
    woken_once(stage, &["\"outcome\": \"needs_person\"", "without running the app", "The totals read well."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_cannot_be_opened_is_one_report_that_says_so() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    hand_over(&stage, "ptask_d").await;
    let run = run_lease(&mut stage).await;
    engineer(&mut stage, &run).await;
    reported(&stage, "needs_person").await;
    woken_once(stage, &["\"outcome\": \"needs_person\"", "The menu is locked"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_agent_that_keeps_crashing_ends_in_one_report() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (_, mut review) = to_review(&mut stage).await;
    for attempt in 1..=3 {
        crash(&mut stage, &review).await;
        if attempt < 3 {
            review = review_lease(&mut stage).await;
            assert_eq!(reports(&stage).await, []);
        }
    }
    reported(&stage, "needs_person").await;
    woken_once(stage, &["\"outcome\": \"needs_person\"", "exited with code 137"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_gets_nowhere_for_an_hour_is_started_again() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (_, review) = to_review(&mut stage).await;
    let turn = review["runId"].as_str().unwrap().to_string();
    execute(&stage.db, &format!("update node_turns set started_at = now() - interval '2 hours' where id = '{turn}'")).await;
    execute(&stage.db, &format!("update events set created_at = now() - interval '90 minutes' where turn_id = '{turn}'")).await;
    let again = review_lease(&mut stage).await;
    assert_ne!(again["runId"], turn.as_str());
    let error: String = sqlx::query_scalar("select error from node_turns where id = $1").bind(&turn).fetch_one(&stage.db).await.unwrap();
    assert!(error.contains("No progress for 60 minutes"), "{error}");
    verdict(&mut stage, &again, "approve", "Fine.").await;
    reported(&stage, "approved").await;
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_killed_in_the_middle_of_a_review_reviews_again_and_reports_once() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (_, cut) = to_review(&mut stage).await;
    let mut stage = stage.restart().await;
    let again = review_lease(&mut stage).await;
    assert_ne!(again["runId"], cut["runId"]);
    assert_eq!(reports(&stage).await, [], "work in review has not stalled");
    let mut stage = stage.restart().await;
    let third = review_lease(&mut stage).await;
    verdict(&mut stage, &cut, "approve", "From a review that was cut off.").await;
    verdict(&mut stage, &third, "approve", "The totals are right.").await;
    reported(&stage, "approved").await;
    let stage = stage.restart().await;
    woken_once(stage, &["The totals are right."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_that_only_the_database_had_is_applied_after_the_restart() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (_, review) = to_review(&mut stage).await;
    let answered = format!(
        "update node_turns set status = 'completed', finished_at = now(),
            output = '{{\"outcome\":\"request_changes\",\"summary\":\"The tax is missing.\",\"comments\":[],\"appRunPassed\":true}}' where id = '{}'",
        review["runId"].as_str().unwrap()
    );
    let mut stage = stage.restart_after(&answered).await;
    let rework = run_lease(&mut stage).await;
    assert!(rework["task"]["objective"].as_str().unwrap().contains("The tax is missing."));
    engineer(&mut stage, &rework).await;
    let second = review_lease(&mut stage).await;
    let mut stage = stage
        .restart_after(&format!(
            "with cut as (update node_turns set status = 'completed', finished_at = now(), output = null where id = '{}' returning id)
             update review_handoffs set stage = 'returning', feedback = 'Round the totals.' where turn_id in (select id from cut)",
            second["runId"].as_str().unwrap()
        ))
        .await;
    let rework = run_lease(&mut stage).await;
    assert!(rework["task"]["objective"].as_str().unwrap().contains("Round the totals."), "comments that were not sent yet are");
    stage.worker.listen(std::time::Duration::from_secs(5)).await;
    let runs: i64 = sqlx::query_scalar("select count(*) from runs").fetch_one(&stage.db).await.unwrap();
    assert_eq!((runs, reports(&stage).await), (3, vec![]), "and only once");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_was_being_opened_reaches_review_after_the_restart() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, _) = to_review(&mut stage).await;
    let mut stage = stage
        .restart_after(&format!(
            "with cut as (update review_handoffs set stage = 'opening', turn_id = null where workstream_id = '{workstream}' returning workstream_id)
             update node_turns set status = 'cancelled', finished_at = now() where workstream_id in (select workstream_id from cut)"
        ))
        .await;
    let review = review_lease(&mut stage).await;
    verdict(&mut stage, &review, "approve", "The totals are right.").await;
    reported(&stage, "approved").await;
    woken_once(stage, &["The totals are right."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_the_engineer_replaces_the_review_that_runs() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = to_review(&mut stage).await;
    let (status, answer) = command(&stage.server, "workstream.message", json!({ "workstreamId": workstream, "text": "Use cents" })).await;
    assert_eq!(status, 200, "{answer}");
    let run = run_lease(&mut stage).await;
    let turn = review["runId"].as_str().unwrap();
    wait_for(&stage.db, &format!("select status = 'cancelled' from node_turns where id = '{turn}'")).await;
    verdict(&mut stage, &review, "approve", "The old totals are right.").await;
    engineer(&mut stage, &run).await;
    let next = review_lease(&mut stage).await;
    assert_eq!(reports(&stage).await, []);
    let rounds: Vec<(i32, String)> = sqlx::query_as("select round, stage from review_handoffs order by created_at").fetch_all(&stage.db).await.unwrap();
    assert_eq!(rounds, [(1, "superseded".into()), (1, "reviewing".into())]);
    verdict(&mut stage, &next, "approve", "Cents it is.").await;
    reported(&stage, "approved").await;
    woken_once(stage, &["Cents it is."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delegating_a_ticket_again_leaves_its_review_alone() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    delegate(&stage.server, &stage.db, "ptask_a").await;
    let run = run_lease(&mut stage).await;
    engineer(&mut stage, &run).await;
    let review = review_lease(&mut stage).await;

    let again = json!({ "kind": "delegate", "taskId": "ptask_a", "objective": "Do it" });
    let refused = act(&stage.server, "again", again.clone()).await;
    assert_ne!(refused["result"]["status"], "applied", "{refused}");
    execute(&stage.db, "update workstreams set status = 'failed' where project_task_id = 'ptask_a'").await;
    let applied = act(&stage.server, "once-more", again).await;
    assert_eq!(applied["result"]["status"], "applied", "{applied}");
    assert_eq!(reports(&stage).await, [], "the first delegation is in review, so the second does not replace it");

    verdict(&mut stage, &review, "approve", "It adds up.").await;
    reported(&stage, "approved").await;
    let open: i64 = sqlx::query_scalar("select count(*) from delegations where ticket_id = 'ptask_a' and ended_at is null").fetch_one(&stage.db).await.unwrap();
    assert_eq!(open, 1, "the verdict ends only the work it is about");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_work_in_review_ends_it() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, _) = to_review(&mut stage).await;
    let (status, answer) = command(&stage.server, "workstream.archive", json!({ "workstreamId": workstream })).await;
    assert_eq!(status, 200, "{answer}");
    reported(&stage, "cancelled").await;
    let open: i64 = sqlx::query_scalar(&format!("select count(*) from review_handoffs where stage in {OPEN}")).fetch_one(&stage.db).await.unwrap();
    assert_eq!(open, 0);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delegated_work_that_waits_for_an_approval_wakes_its_manager_while_it_waits() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, run) = hand_over(&stage, "ptask_a").await;
    run_lease(&mut stage).await;
    let ask = |id: &str| {
        let payload = json!({ "approvalId": id, "runId": run, "action": "permission", "title": "Reach the staging database", "detail": "It needs the data.", "severity": "normal" });
        let (workstream, run, id, db) = (workstream.clone(), run.clone(), id.to_string(), stage.db.clone());
        async move {
            sqlx::query("insert into approvals (id, workstream_id, run_id, action, status) values ($1,$2,$3,'permission','pending')").bind(&id).bind(&workstream).bind(&run).execute(&db).await.unwrap();
            let mut tx = db.begin().await.unwrap();
            autopilot_server::domain::store::append_workstream(&mut tx, &workstream, &[("approval.requested", payload)], "worker").await.unwrap();
            tx.commit().await.unwrap();
        }
    };
    execute(&stage.db, "update runtimes set status = 'offline'").await;
    ask("apv_settled").await;
    execute(&stage.db, "update approvals set status = 'approved' where id = 'apv_settled'").await;
    execute(&stage.db, "update runtimes set status = 'online'").await;
    stage.worker.listen(std::time::Duration::from_secs(5)).await;
    assert_eq!(stage.turns().await, 0, "an answered approval is no news");
    ask("apv_waits").await;
    let turn = next_turn(&mut stage.worker).await;
    let said = prompt(&turn).rsplit("How work you delegated ended").next().unwrap().to_string();
    assert!(said.contains("apv_waits") && said.contains("approval_requested") && !said.contains("apv_settled"), "{said}");
    end_turn(&mut stage.worker, &turn, "completed", "The worker needs your approval.").await;
    wait_for(&stage.db, "select exists (select 1 from agent_notices where approval_id = 'apv_waits' and handled_at is not null)").await;
    stage.worker.listen(SETTLE).await;
    assert_eq!((stage.turns().await, reports(&stage).await), (1, vec![]));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_fails_after_the_report_wakes_the_manager_too() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    execute(&stage.db, "update projects set configuration = jsonb_set(configuration, '{workflow,links}', (select jsonb_agg(link) from jsonb_array_elements(configuration#>'{workflow,links}') link where link->>'to' <> 'review'))").await;
    hand_over(&stage, "ptask_d").await;
    let run = run_lease(&mut stage).await;
    engineer(&mut stage, &run).await;
    reported(&stage, "done").await;
    wait_for(&stage.db, "select exists (select 1 from agent_notices where kind = 'change_failed')").await;
    let turn = next_turn(&mut stage.worker).await;
    let said = prompt(&turn);
    assert!(said.contains("\"outcome\": \"done\"") && said.contains("change_failed") && said.contains("The menu is locked"), "{said}");
    stage.close().await;
}

/// The nodes and links of the project's workflow, and whether the project saved it.
async fn workflow_of(stage: &Stage, project: &str) -> (Value, Value) {
    let (status, answer) = stage.server.call("GET", &format!("/api/projects/{project}/workflow"), None).await;
    assert_eq!(status, 200, "{answer}");
    (answer["source"].clone(), answer["workflow"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_project_has_a_review_agent() {
    let Some(stage) = stage().await else { return };
    let (status, created) = command(&stage.server, "project.create", json!({ "name": "Fresh" })).await;
    assert_eq!(status, 200, "{created}");
    let expected = (json!("saved"), json!(autopilot_contracts::project_workflow::new_project_workflow()));
    assert_eq!(workflow_of(&stage, created["result"]["projectId"].as_str().unwrap()).await, expected);
    assert_eq!(workflow_of(&stage, "proj_notes").await, expected, "the demo project");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_from_before_the_review_agent_keeps_its_workflow() {
    let Some((stage, _stub)) = reviewed().await else { return };
    let own = r#"{"version":1,"name":"Own","entry":"lead","nodes":[
        {"id":"lead","title":"Planning","plugin":"autopilot.planning","agent":"autopilot.planning/agent","order":0,"lead":true},
        {"id":"build","title":"Engineering","plugin":"autopilot.engineering","agent":"autopilot.engineering/agent","order":1,"lead":false}],
        "links":[{"from":"lead","to":"build","trigger":"ticket.ready"}]}"#;
    let configuration = "select configuration from projects where id = 'proj_del'";
    let stage = stage.restart_after(&format!("update projects set configuration = configuration || jsonb_build_object('workflow', '{own}'::jsonb) where id = 'proj_del'")).await;
    let stored: Value = sqlx::query_scalar(configuration).fetch_one(&stage.db).await.unwrap();
    assert_eq!(stored["workflow"], serde_json::from_str::<Value>(own).unwrap());

    let stage = stage.restart_after("update projects set configuration = configuration - 'workflow' where id = 'proj_del'").await;
    let stored: Value = sqlx::query_scalar(configuration).fetch_one(&stage.db).await.unwrap();
    assert!(stored.get("workflow").is_none(), "{stored}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_never_saved_a_workflow_is_not_reviewed() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    execute(&stage.db, "update projects set configuration = configuration - 'workflow' where id = 'proj_del'").await;
    let default = json!(autopilot_contracts::project_workflow::default_project_workflow());
    assert_eq!(workflow_of(&stage, "proj_del").await, (json!("default"), default));
    hand_over(&stage, "ptask_a").await;
    let run = run_lease(&mut stage).await;
    engineer(&mut stage, &run).await;
    reported(&stage, "done").await;
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_opened_after_the_engineer_went_on_is_reviewed_when_that_run_ends() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, _) = to_review(&mut stage).await;
    let (status, answer) = command(&stage.server, "workstream.message", json!({ "workstreamId": workstream, "text": "Use cents" })).await;
    assert_eq!(status, 200, "{answer}");
    let run = run_lease(&mut stage).await;
    let turn = json!({ "agent": "autopilot.review/agent", "projectId": "proj_del", "workstreamId": workstream, "title": "Review", "objective": "Review it", "adapter": "scripted" });
    let refused = autopilot_server::domain::review_handoffs::queue_review(&stage.db, &turn, &workstream, 3).await.unwrap_err();
    assert!(refused.contains("when that run ends"), "{refused}");
    engineer(&mut stage, &run).await;
    let review = review_lease(&mut stage).await;
    assert_eq!(reports(&stage).await, []);
    verdict(&mut stage, &review, "approve", "Cents it is.").await;
    reported(&stage, "approved").await;
    stage.close().await;
}
