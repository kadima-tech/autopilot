//! GitLab CI pipelines (`CiSource`), read with the token the forge holds. A
//! pipeline is a run and a job is a check; GitLab has no steps inside a job.

use autopilot_contracts::js;
use futures_util::future::join_all;
use serde_json::{json, Value};

use super::{text, GitLab, Reply};
use crate::auth::encode_uri_component;
use crate::domain::forge_ci::{ci_error, ci_failure_for_status, log_state_for_status, merge_runs, rollup_status, run_seconds, BRANCH_RUNS, COMMIT_RUNS_PAGE, COMMIT_RUNS_PAGES, RUN_LOG_JOBS};
use crate::plugin_host::process::CallError;

/// `gitlabCheckStatus`: a GitLab job or pipeline status as a shared status.
pub fn check_status(status: Option<&str>) -> &'static str {
    match status {
        Some("success") => "passed",
        Some("running") => "running",
        Some("failed") => "failed",
        Some("canceled" | "canceling") => "cancelled",
        Some("skipped" | "manual") => "skipped",
        _ => "pending",
    }
}

/// A conclusion worth naming beside the status; GitLab's statuses are already the words it shows.
fn conclusion(status: Option<&str>) -> Value {
    match status {
        Some(word @ ("failed" | "canceled" | "skipped" | "manual")) => json!(word),
        _ => Value::Null,
    }
}

fn job_name(job: &Value) -> String {
    match (text(job, "stage").filter(|stage| !stage.is_empty()), text(job, "name").filter(|name| !name.is_empty())) {
        (Some(stage), Some(name)) => format!("{stage} / {name}"),
        _ => js::to_string(job.get("name")).unwrap_or_else(|| "job".into()),
    }
}

fn seconds(value: Option<f64>) -> Value {
    value.map_or(Value::Null, js::number_value)
}

/// A duration GitLab reported, rounded to whole seconds.
fn duration(value: &Value) -> Option<f64> {
    value.get("duration").and_then(Value::as_f64).map(f64::round)
}

fn present<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|found| !found.is_null())
}

/// `gitlabRun`: a pipeline as a run.
pub fn gitlab_run(pipeline: &Value, now_ms: f64) -> Value {
    let raw = text(pipeline, "status");
    let status = check_status(raw);
    let started_at = text(pipeline, "started_at").or_else(|| text(pipeline, "created_at"));
    let took = if status == "running" {
        run_seconds(status, started_at, None, now_ms)
    } else {
        duration(pipeline).or_else(|| run_seconds(status, started_at, text(pipeline, "finished_at").or_else(|| text(pipeline, "updated_at")), now_ms))
    };
    let name = text(pipeline, "name").filter(|name| !name.is_empty()).unwrap_or("Pipeline");
    json!({
        "id": js::to_string(pipeline.get("id")).unwrap_or_default(),
        "name": name,
        "number": present(pipeline, "iid").or_else(|| present(pipeline, "id")).cloned().unwrap_or(Value::Null),
        "sha": js::to_string(pipeline.get("sha")).unwrap_or_default(),
        "status": status,
        "conclusion": conclusion(raw),
        "startedAt": started_at,
        "durationSeconds": seconds(took),
        "url": present(pipeline, "web_url").cloned().unwrap_or(Value::Null),
        "trigger": if text(pipeline, "source") == Some("merge_request_event") { "change" } else { "branch" },
    })
}

/// `gitlabCheck`: a job as a check.
pub fn gitlab_check(job: &Value, now_ms: f64) -> Value {
    let status = check_status(text(job, "status"));
    let started_at = text(job, "started_at");
    let took = if status == "running" { run_seconds(status, started_at, None, now_ms) } else { duration(job) };
    json!({
        "name": job_name(job),
        "status": status,
        "startedAt": started_at,
        "durationSeconds": seconds(took),
        "runId": job.get("id").filter(|id| js::truthy(Some(id))).and_then(|id| js::to_string(Some(id))),
        "url": present(job, "web_url").cloned().unwrap_or(Value::Null),
    })
}

fn listed(value: Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items,
        _ => Vec::new(),
    }
}

impl GitLab<'_> {
    async fn ci_get(&self, path: &str) -> Result<Reply, CallError> {
        if self.token.is_none() {
            return Err(ci_error("no_connection", "GitLab is not connected. Connect it in Provider connections."));
        }
        self.send("GET", self.api(path), None).await.map_err(|err| ci_error("refused", format!("GitLab could not be reached: {err}")))
    }

    async fn ci_json(&self, path: &str) -> Result<Value, CallError> {
        let reply = self.ci_get(path).await?;
        if !reply.ok() {
            let failure = ci_failure_for_status(reply.status);
            let message = match failure {
                "no_connection" => "GitLab rejected the connection. Reconnect it in Provider connections.".to_string(),
                "denied" => "GitLab did not allow reading pipelines for this project.".to_string(),
                _ => format!("GitLab answered HTTP {}.", reply.status),
            };
            return Err(ci_error(failure, message));
        }
        serde_json::from_str(&reply.body).map_err(|err| CallError::new(err.to_string()))
    }

    /// A job's trace; one that cannot be read says why instead of failing the run.
    async fn job_log(&self, project: &str, job: &Value) -> Result<(Value, &'static str), CallError> {
        if present(job, "erased_at").is_some() {
            return Ok((Value::Null, "expired"));
        }
        let id = encode_uri_component(&js::to_string(job.get("id")).unwrap_or_else(|| "undefined".into()));
        let reply = self.ci_get(&format!("/projects/{project}/jobs/{id}/trace")).await?;
        if !reply.ok() {
            return Ok((Value::Null, log_state_for_status(reply.status)));
        }
        Ok((Value::String(reply.body), "ok"))
    }

    pub(super) async fn ci_head(&self, target: &str, default_branch: &str) -> Result<Value, CallError> {
        let project = encode_uri_component(target);
        let latest = listed(self.ci_json(&format!("/projects/{project}/pipelines?ref={}&per_page=1", encode_uri_component(default_branch))).await?);
        let Some(pipeline) = latest.first().filter(|pipeline| js::truthy(pipeline.get("id"))) else {
            return Ok(json!({ "branch": default_branch, "sha": "", "status": "skipped", "checks": [] }));
        };
        let id = js::to_string(pipeline.get("id")).unwrap_or_default();
        let jobs = listed(self.ci_json(&format!("/projects/{project}/pipelines/{id}/jobs?per_page=100")).await?);
        let checks: Vec<Value> = jobs.iter().map(|job| gitlab_check(job, self.now_ms)).collect();
        let sha = js::to_string(pipeline.get("sha")).unwrap_or_default();
        Ok(json!({ "branch": default_branch, "sha": sha, "status": rollup_status(&checks), "checks": checks }))
    }

    /// A merge request's own pipelines run on its merge ref, not the branch, so they are read beside the branch's.
    pub(super) async fn ci_runs(&self, target: &str, branch: &str, change: Option<f64>) -> Result<Value, CallError> {
        let project = encode_uri_component(target);
        let mut paths = vec![format!("/projects/{project}/pipelines?ref={}&per_page={BRANCH_RUNS}", encode_uri_component(branch))];
        if let Some(change) = change {
            paths.push(format!("/projects/{project}/merge_requests/{}/pipelines?per_page={BRANCH_RUNS}", js::number(change)));
        }
        let mut lists = Vec::new();
        for read in join_all(paths.iter().map(|path| self.ci_json(path))).await {
            lists.push(listed(read?).iter().map(|pipeline| gitlab_run(pipeline, self.now_ms)).collect());
        }
        Ok(Value::Array(merge_runs(lists, Some(BRANCH_RUNS))))
    }

    /// Filtered by commit, not ref: a pipeline is found whichever branch or merge request ran it.
    pub(super) async fn ci_commit_runs(&self, target: &str, sha: &str) -> Result<Value, CallError> {
        let project = encode_uri_component(target);
        let mut all: Vec<Value> = Vec::new();
        for page in 1..=COMMIT_RUNS_PAGES {
            let items = listed(self.ci_json(&format!("/projects/{project}/pipelines?sha={}&per_page={COMMIT_RUNS_PAGE}&page={page}", encode_uri_component(sha))).await?);
            let short = items.len() < COMMIT_RUNS_PAGE;
            all.extend(items);
            if short {
                break;
            }
        }
        Ok(Value::Array(all.iter().map(|pipeline| gitlab_run(pipeline, self.now_ms)).collect()))
    }

    pub(super) async fn ci_run(&self, target: &str, run_id: &str) -> Result<Value, CallError> {
        let project = encode_uri_component(target);
        let id = encode_uri_component(run_id);
        let run = gitlab_run(&self.ci_json(&format!("/projects/{project}/pipelines/{id}")).await?, self.now_ms);
        let list = listed(self.ci_json(&format!("/projects/{project}/pipelines/{id}/jobs?per_page=100")).await?);
        let jobs = join_all(list.iter().enumerate().map(|(ix, job)| {
            let project = project.clone();
            async move {
                let (log, log_state) = if ix < RUN_LOG_JOBS { self.job_log(&project, job).await? } else { (Value::Null, "missing") };
                let raw = text(job, "status");
                Ok::<Value, CallError>(json!({
                    "id": js::to_string(job.get("id")).unwrap_or_else(|| ix.to_string()),
                    "name": job_name(job),
                    "status": check_status(raw),
                    "conclusion": conclusion(raw),
                    "startedAt": present(job, "started_at").cloned().unwrap_or(Value::Null),
                    "completedAt": present(job, "finished_at").cloned().unwrap_or(Value::Null),
                    "url": present(job, "web_url").cloned().unwrap_or(Value::Null),
                    // GitLab has no steps inside a job: the job is the step.
                    "steps": [],
                    "log": log,
                    "logState": log_state,
                }))
            }
        }))
        .await
        .into_iter()
        .collect::<Result<Vec<Value>, CallError>>()?;
        Ok(json!({ "run": run, "jobs": jobs }))
    }
}
