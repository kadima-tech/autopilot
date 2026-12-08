//! GitHub Actions and other check suites (`CiSource`), read with the token the
//! forge holds. A workflow run is a run, a check run is a check, and a job's
//! steps are its steps.

use autopilot_contracts::js;
use futures_util::future::join_all;
use serde_json::{json, Value};

use super::forge::GitHub;
use super::api::Reply;
use crate::auth::encode_uri_component;
use crate::domain::forge_ci::{ci_error, ci_failure_for_status, log_state_for_status, rollup_status, run_seconds, BRANCH_RUNS, COMMIT_RUNS_PAGE, COMMIT_RUNS_PAGES, RUN_LOG_JOBS};
use crate::plugin_host::process::CallError;

/// Events whose runs belong to the branch's pull request rather than a push to it.
const CHANGE_EVENTS: &[&str] = &["pull_request", "pull_request_target", "pull_request_review"];

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn present<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|found| !found.is_null())
}

fn or_null(value: Option<&Value>) -> Value {
    value.cloned().unwrap_or(Value::Null)
}

/// `githubCheckStatus`: GitHub splits a check's state into a status and, once complete, a conclusion.
pub fn check_status(status: Option<&str>, conclusion: Option<&str>) -> &'static str {
    match status {
        Some("in_progress") => return "running",
        Some(status) if !status.is_empty() && status != "completed" => return "pending",
        _ => {}
    }
    match conclusion {
        Some("success") => "passed",
        Some("neutral" | "skipped") => "skipped",
        Some("cancelled") => "cancelled",
        Some("stale") => "pending",
        _ => "failed",
    }
}

/// A conclusion worth naming beside the status: anything but plain success while the run is done.
pub fn conclusion_word(status: Option<&str>, conclusion: Option<&str>) -> Value {
    match conclusion {
        Some(conclusion) if status == Some("completed") && !conclusion.is_empty() && conclusion != "success" => json!(conclusion),
        _ => Value::Null,
    }
}

fn seconds(value: Option<f64>) -> Value {
    value.map_or(Value::Null, js::number_value)
}

/// `githubRun`: a workflow run as a run.
pub fn github_run(run: &Value, now_ms: f64) -> Value {
    let (raw, conclusion) = (text(run, "status"), text(run, "conclusion"));
    let status = check_status(raw, conclusion);
    let started_at = text(run, "run_started_at").or_else(|| text(run, "created_at"));
    let name = [text(run, "name"), text(run, "display_title")].into_iter().flatten().find(|name| !name.is_empty()).unwrap_or("Workflow");
    let event = js::to_string(run.get("event")).unwrap_or_default();
    json!({
        "id": js::to_string(run.get("id")).unwrap_or_default(),
        "name": name,
        "number": or_null(present(run, "run_number")),
        "sha": js::to_string(run.get("head_sha")).unwrap_or_default(),
        "status": status,
        "conclusion": conclusion_word(raw, conclusion),
        "startedAt": started_at,
        "durationSeconds": seconds(run_seconds(status, started_at, text(run, "updated_at"), now_ms)),
        "url": or_null(present(run, "html_url")),
        "trigger": if CHANGE_EVENTS.contains(&event.as_str()) { "change" } else { "branch" },
    })
}

/// `githubCheck`: a check run as a check.
pub fn github_check(run: &Value, now_ms: f64) -> Value {
    let status = check_status(text(run, "status"), text(run, "conclusion"));
    let started_at = text(run, "started_at");
    json!({
        "name": js::to_string(run.get("name")).unwrap_or_else(|| "check".into()),
        "status": status,
        "startedAt": started_at,
        "durationSeconds": seconds(run_seconds(status, started_at, text(run, "completed_at"), now_ms)),
        "runId": run.get("id").filter(|id| js::truthy(Some(id))).and_then(|id| js::to_string(Some(id))),
        "url": or_null(present(run, "html_url")),
    })
}

fn list(body: &Value, key: &str) -> Vec<Value> {
    body.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

impl GitHub<'_> {
    async fn ci_get(&self, path: &str) -> Result<Reply, CallError> {
        let Some(token) = self.token().await else {
            return Err(ci_error("no_connection", "GitHub is not connected. Connect it in Provider connections."));
        };
        self.send_with(&token, "GET", path, None).await.map_err(|err| ci_error("refused", format!("GitHub could not be reached: {err}")))
    }

    async fn ci_json(&self, path: &str) -> Result<Value, CallError> {
        let reply = self.ci_get(path).await?;
        if !reply.ok() {
            let failure = ci_failure_for_status(reply.status);
            let message = match failure {
                "no_connection" => "GitHub rejected the connection. Reconnect it in Provider connections.".to_string(),
                "denied" => "GitHub did not allow reading checks for this repository.".to_string(),
                _ => format!("GitHub answered HTTP {}.", reply.status),
            };
            return Err(ci_error(failure, message));
        }
        serde_json::from_str(&reply.body).map_err(|err| CallError::new(err.to_string()))
    }

    /// A job's log; one that cannot be read says why instead of failing the run.
    async fn job_log(&self, target: &str, job: &Value) -> Result<(Value, &'static str), CallError> {
        let id = encode_uri_component(&js::to_string(job.get("id")).unwrap_or_else(|| "undefined".into()));
        let reply = self.ci_get(&format!("/repos/{target}/actions/jobs/{id}/logs")).await?;
        if !reply.ok() {
            return Ok((Value::Null, log_state_for_status(reply.status)));
        }
        Ok((Value::String(reply.body), "ok"))
    }

    pub(super) async fn ci_head(&self, target: &str, default_branch: &str) -> Result<Value, CallError> {
        let head = self.ci_json(&format!("/repos/{target}/commits/{}", encode_uri_component(default_branch))).await?;
        let sha = js::to_string(head.get("sha")).unwrap_or_else(|| "undefined".into());
        let body = self.ci_json(&format!("/repos/{target}/commits/{sha}/check-runs?per_page=100")).await?;
        let checks: Vec<Value> = list(&body, "check_runs").iter().map(|run| github_check(run, self.now_ms)).collect();
        Ok(json!({ "branch": default_branch, "sha": or_null(head.get("sha")), "status": rollup_status(&checks), "checks": checks }))
    }

    /// A pull request's runs are on its head branch, so one read covers the branch's history and its change request's.
    pub(super) async fn ci_runs(&self, target: &str, branch: &str) -> Result<Value, CallError> {
        let body = self.ci_json(&format!("/repos/{target}/actions/runs?branch={}&per_page={BRANCH_RUNS}", encode_uri_component(branch))).await?;
        Ok(Value::Array(list(&body, "workflow_runs").iter().map(|run| github_run(run, self.now_ms)).collect()))
    }

    /// Filtered by commit, not branch: a run is found whichever branch or event filed it.
    pub(super) async fn ci_commit_runs(&self, target: &str, sha: &str) -> Result<Value, CallError> {
        let mut all: Vec<Value> = Vec::new();
        for page in 1..=COMMIT_RUNS_PAGES {
            let body = self.ci_json(&format!("/repos/{target}/actions/runs?head_sha={}&per_page={COMMIT_RUNS_PAGE}&page={page}", encode_uri_component(sha))).await?;
            let items = list(&body, "workflow_runs");
            let total = body.get("total_count").and_then(Value::as_f64);
            let short = items.len() < COMMIT_RUNS_PAGE;
            all.extend(items);
            if short || total.is_some_and(|total| all.len() as f64 >= total) {
                break;
            }
        }
        Ok(Value::Array(all.iter().map(|run| github_run(run, self.now_ms)).collect()))
    }

    pub(super) async fn ci_run(&self, target: &str, run_id: &str) -> Result<Value, CallError> {
        let id = encode_uri_component(run_id);
        let run = github_run(&self.ci_json(&format!("/repos/{target}/actions/runs/{id}")).await?, self.now_ms);
        let body = self.ci_json(&format!("/repos/{target}/actions/runs/{id}/jobs?per_page=100")).await?;
        let listed = list(&body, "jobs");
        let jobs = join_all(listed.iter().enumerate().map(|(ix, job)| async move {
            let (log, log_state) = if ix < RUN_LOG_JOBS { self.job_log(target, job).await? } else { (Value::Null, "missing") };
            let (raw, conclusion) = (text(job, "status"), text(job, "conclusion"));
            let steps: Vec<Value> = list(job, "steps")
                .iter()
                .map(|step| {
                    let (raw, conclusion) = (text(step, "status"), text(step, "conclusion"));
                    json!({
                        "name": js::to_string(step.get("name")).unwrap_or_else(|| "step".into()),
                        "status": check_status(raw, conclusion),
                        "conclusion": conclusion_word(raw, conclusion),
                        "startedAt": or_null(present(step, "started_at")),
                        "completedAt": or_null(present(step, "completed_at")),
                    })
                })
                .collect();
            Ok::<Value, CallError>(json!({
                "id": js::to_string(job.get("id")).unwrap_or_else(|| ix.to_string()),
                "name": js::to_string(job.get("name")).unwrap_or_else(|| "job".into()),
                "status": check_status(raw, conclusion),
                "conclusion": conclusion_word(raw, conclusion),
                "startedAt": or_null(present(job, "started_at")),
                "completedAt": or_null(present(job, "completed_at")),
                "url": or_null(present(job, "html_url")),
                "steps": steps,
                "log": log,
                "logState": log_state,
            }))
        }))
        .await
        .into_iter()
        .collect::<Result<Vec<Value>, CallError>>()?;
        Ok(json!({ "run": run, "jobs": jobs }))
    }
}
