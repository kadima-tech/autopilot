use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::delegation::{delegate, finish, free, prompt, stage_with, Stage};
use super::git::{commit, git};
use super::http_stub::{serve, Stub};
use super::worker::{execute, fence, wait_for, with};

pub const FORGE_REMOTE: &str = "https://gitlab.example.test/acme/app.git";
pub const OPEN: &str = "('opening','reviewing','returning')";
/// The change of `ptask_b`, "Fix the login", touches authentication.
pub const HIGH_RISK_CHANGE: i64 = 13;

pub fn gitlab(method: &str, target: &str, body: &str) -> (u16, String) {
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

/// The state of change 12, which merging moves on along with the `main` of its repository.
#[derive(Default)]
pub struct Forge {
    change: Mutex<Option<(PathBuf, String, &'static str)>>,
}

impl Forge {
    /// Puts the change of `branch` in this state, as someone does on the forge itself.
    pub fn set(&self, stage: &Stage, branch: &str, state: &'static str) {
        *self.change.lock().unwrap() = Some((stage.database.data_dir().join("source"), branch.into(), state));
    }

    fn answer(&self, method: &str, target: &str) -> Option<(u16, String)> {
        let mut change = self.change.lock().unwrap();
        let (source, branch, state) = change.as_mut()?;
        match (method, target.rsplit('/').next()?) {
            ("GET", "12") => {}
            ("PUT", "merge") => {
                git(source, &["update-ref", "refs/heads/main", &format!("refs/heads/{branch}")]);
                *state = "merged";
            }
            _ => return None,
        }
        let head = git(source, &["rev-parse", &format!("refs/heads/{branch}")]);
        let merged = (*state == "merged").then_some(&head);
        let answer = json!({ "iid": 12, "web_url": "https://gitlab.example.test/acme/app/-/merge_requests/12", "state": state, "merge_status": "can_be_merged",
                             "source_branch": branch, "sha": head, "merge_commit_sha": merged });
        Some((200, answer.to_string()))
    }
}

/// A delegating project on a stub of GitLab whose workflow sends Engineering's changes to Review and its comments back.
pub async fn reviewed() -> Option<(Stage, Stub)> {
    reviewed_on(Arc::default()).await
}

pub async fn reviewed_on(forge: Arc<Forge>) -> Option<(Stage, Stub)> {
    let stub = serve(move |method, target, body| forge.answer(method, target).unwrap_or_else(|| gitlab(method, target, body))).await;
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

/// Commits something new on the run's branch and completes it.
pub async fn engineer(stage: &mut Stage, lease: &Value) {
    let home = std::path::PathBuf::from(lease["workspace"]["path"].as_str().unwrap());
    commit(&home, "notes.md", &format!("Made by {}\n", lease["runId"].as_str().unwrap()), "Make it add up");
    finish(&mut stage.worker, lease, "completed", None).await;
}

pub async fn verdict(stage: &mut Stage, lease: &Value, outcome: &str, summary: &str) {
    judged(stage, lease, outcome, summary, true).await;
}

pub async fn judged(stage: &mut Stage, lease: &Value, outcome: &str, summary: &str, app_ran: bool) {
    let output = json!({ "outcome": outcome, "summary": summary, "comments": [], "appRunPassed": app_ran });
    stage.worker.send(with(&fence(lease), json!({ "type": "complete", "status": "completed", "summary": summary, "output": output }))).await;
}

/// Where this branch is on the forge.
pub fn pushed_head(stage: &Stage, branch: &str) -> String {
    git(&stage.database.data_dir().join("source"), &["rev-parse", &format!("refs/heads/{branch}")])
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
