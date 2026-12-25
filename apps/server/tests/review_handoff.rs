mod support;

use std::path::Path;

use serde_json::{json, Value};

use support::delegation::{act, command, delegate, end_turn, finish, free, kinds, next_turn, prompt, stage, stage_with, told, Stage};
use support::git::commit;
use support::worker::{execute, fence, wait_for, with, SETTLE};

const FORGE_REMOTE: &str = "https://gitlab.example.test/acme/app.git";
const OPEN: &str = "('opening','reviewing','returning')";

fn gitlab(method: &str, target: &str, body: &str) -> (u16, String) {
    let path = target.split('?').next().unwrap_or(target);
    let merge_request = json!({ "iid": 12, "web_url": "https://gitlab.example.test/acme/app/-/merge_requests/12", "state": "opened", "source_branch": "autopilot/work" });
    match (method, path) {
        ("GET", "/api/v4/user") => (200, json!({ "id": 7, "username": "stub-user" }).to_string()),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests") if body.contains("Fix the menu") => (422, json!({ "message": "The menu is locked" }).to_string()),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests") => (201, merge_request.to_string()),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/12/diffs") => {
            (200, json!([{ "old_path": "notes.md", "new_path": "notes.md", "diff": "@@ -0,0 +1 @@\n+It adds up\n" }]).to_string())
        }
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests/12/notes") => (201, json!({ "id": 1 }).to_string()),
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
    let mut workflow: Value = serde_json::from_str(include_str!("../../../crates/contracts/data/project-workflow.defaults.json")).unwrap();
    if !workflow["nodes"].as_array().unwrap().iter().any(|node| node["id"] == "review") {
        workflow["nodes"].as_array_mut().unwrap().push(json!({ "id": "review", "title": "Review", "plugin": "autopilot.review", "agent": "autopilot.review/agent", "order": 4, "lead": false }));
        workflow["links"].as_array_mut().unwrap().extend([
            json!({ "from": "engineering", "to": "review", "trigger": "pr.opened" }),
            json!({ "from": "review", "to": "engineering", "trigger": "work.state_changed" }),
        ]);
    }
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
    let output = json!({ "outcome": outcome, "summary": summary, "comments": [], "appRunPassed": true });
    stage.worker.send(with(&fence(lease), json!({ "type": "complete", "status": "completed", "summary": summary, "output": output }))).await;
}

async fn crash(stage: &mut Stage, lease: &Value) {
    stage.worker.send(with(&fence(lease), json!({ "type": "complete", "status": "failed", "error": "The harness exited with code 137" }))).await;
}

/// Delegates the ticket and takes it to its first review.
async fn to_review(stage: &mut Stage) -> (String, Value) {
    let (workstream, _) = hand_over(stage, "ptask_a").await;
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
    let (_, review) = to_review(&mut stage).await;
    verdict(&mut stage, &review, "blocked", "The staging database is out of reach.").await;
    reported(&stage, "needs_person").await;
    assert_eq!(kinds(&told(&stage.db).await), ["needs_decision"]);
    woken_once(stage, &["\"outcome\": \"needs_person\"", "The staging database is out of reach."]).await;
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

#[tokio::test(flavor = "multi_thread")]
async fn every_project_has_a_review_agent_until_someone_removes_it() {
    let Some(stage) = stage().await else { return };
    let nodes = "select coalesce(jsonb_agg(node->>'id'), '[]') from projects p, jsonb_array_elements(p.configuration#>'{workflow,nodes}') node where p.id = 'proj_del'";
    let default: Value = serde_json::from_str(include_str!("../../../crates/contracts/data/project-workflow.defaults.json")).unwrap();
    assert!(default["nodes"].as_array().unwrap().iter().any(|node| node["agent"] == "autopilot.review/agent"));
    let own = r#"{"version":1,"name":"Own","entry":"lead","nodes":[
        {"id":"lead","title":"Planning","plugin":"autopilot.planning","agent":"autopilot.planning/agent","order":0,"lead":true},
        {"id":"build","title":"Engineering","plugin":"autopilot.engineering","agent":"autopilot.engineering/agent","order":1,"lead":false}],
        "links":[{"from":"lead","to":"build","trigger":"ticket.ready"}]}"#;
    let before = format!("with old as (delete from schema_markers where id = 'workflow.review_node') update projects set configuration = configuration || jsonb_build_object('workflow', '{own}'::jsonb) where id = 'proj_del'");
    let stage = stage.restart_after(&before).await;
    let stored: Value = sqlx::query_scalar(nodes).fetch_one(&stage.db).await.unwrap();
    assert_eq!(stored, json!(["lead", "build", "review"]));
    let links: Value = sqlx::query_scalar("select configuration#>'{workflow,links}' from projects where id = 'proj_del'").fetch_one(&stage.db).await.unwrap();
    let ways: Vec<_> = links.as_array().unwrap().iter().map(|link| (link["from"].as_str().unwrap(), link["to"].as_str().unwrap(), link["trigger"].as_str().unwrap(), link["response"].as_str())).collect();
    assert_eq!(ways, [("lead", "build", "ticket.ready", None), ("build", "review", "pr.opened", Some("work.state_changed"))]);
    let (status, shown) = stage.server.call("GET", "/api/projects/proj_del/workflow", None).await;
    assert!(status != 200 || shown.to_string().contains("autopilot.review/agent"), "{shown}");

    let removed = format!("update projects set configuration = jsonb_set(configuration, '{{workflow}}', '{own}'::jsonb) where id = 'proj_del'");
    let stage = stage.restart_after(&removed).await;
    let stored: Value = sqlx::query_scalar(nodes).fetch_one(&stage.db).await.unwrap();
    assert_eq!(stored, json!(["lead", "build"]));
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
