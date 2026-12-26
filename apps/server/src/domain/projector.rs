use std::collections::HashSet;

use autopilot_contracts::discovery::discovery_attention;
use autopilot_contracts::domain::{PushRefusalKind, WorkspaceMode, WorkstreamStatus};
use autopilot_contracts::js;
use autopilot_contracts::needs_action::Wait;
use autopilot_contracts::pending::{attention_decision, attention_kind};
use autopilot_contracts::schema::js_to_number;
use autopilot_contracts::workstream_attention::{unpushed_attention_detail, unpushed_refused_attention};
use autopilot_contracts::workstream_presentation::{auto_archive_reason, change_merged, linked_change_flags, AutoArchiveInput};
use autopilot_contracts::views::WorkstreamKind;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use sqlx::{PgConnection, Row};

use crate::domain::ids::new_id;
use crate::domain::owed_messages;
use crate::domain::review_handoffs;
use crate::domain::signals::{reaction, Reaction, Role, SignalKind};

pub const PAUSE_ATTENTION_DETAIL: &str = "Nothing continues this run by itself. Resume it when you are ready.";

pub const PROJECTION_EVENT_FILTER: &str = "type not in (
          'agent.message', 'agent.thinking', 'agent.image', 'tool.call', 'user.message'
        )
        and (
          type <> 'run.progress'
          or payload->>'step' is not null
          or payload->>'total' is not null
        )";

#[derive(Debug, Clone, PartialEq)]
pub struct DerivedAttention {
    pub dedupe_key: String,
    pub kind: &'static str,
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub action: &'static str,
    pub approval_id: Option<String>,
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Unpushed {
    pub runtime_id: String,
    pub runtime_name: String,
    pub sha: String,
    pub refused: Option<PushRefusalKind>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceState {
    pub head_sha: Option<String>,
    pub pr_status: Option<Value>,
    pub unpushed: Option<Unpushed>,
    pub branch_base_sha: Option<String>,
    pub repo_ready: bool,
    pub workspace_mode: Option<WorkspaceMode>,
    pub ci: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WorkstreamStats {
    pub files_changed: f64,
    pub additions: f64,
    pub deletions: f64,
    pub commits: f64,
    pub tests_passed: f64,
    pub tests_failed: f64,
    pub steps_done: f64,
    pub steps_total: f64,
}

impl WorkstreamStats {
    pub fn to_json(&self) -> Value {
        json!({
            "filesChanged": js::number_value(self.files_changed),
            "additions": js::number_value(self.additions),
            "deletions": js::number_value(self.deletions),
            "commits": js::number_value(self.commits),
            "testsPassed": js::number_value(self.tests_passed),
            "testsFailed": js::number_value(self.tests_failed),
            "stepsDone": js::number_value(self.steps_done),
            "stepsTotal": js::number_value(self.steps_total),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChangeLink {
    pub provider: String,
    pub number: f64,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Projection {
    pub status: &'static str,
    pub archived: bool,
    pub archived_changed: bool,
    pub finished_since_decision: bool,
    pub attentions: Vec<DerivedAttention>,
    pub stats: WorkstreamStats,
    pub change_request: Option<ChangeLink>,
    pub workspace: WorkspaceState,
    pub run_statuses: Vec<(String, String)>,
    /// The plan of each run that declared one.
    pub run_steps: IndexMap<String, Value>,
}

pub struct LoggedEvent {
    pub kind: String,
    pub payload: Value,
}

struct Run {
    status: String,
}

fn key(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "undefined".to_string(),
    }
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        other => js::to_string(other).unwrap_or_default(),
    }
}

fn string_or(value: Option<&Value>, fallback: &str) -> String {
    js::to_string(value).unwrap_or_else(|| fallback.to_string())
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn number_or_zero(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        other => js_to_number(other),
    }
}

fn object_like(value: Option<&Value>) -> Option<Value> {
    value.filter(|value| value.is_object() || value.is_array()).cloned()
}

fn refusal(value: Option<&Value>) -> Option<PushRefusalKind> {
    value.and_then(Value::as_str).and_then(PushRefusalKind::from_wire)
}

fn workspace_mode(value: Option<&Value>) -> Option<WorkspaceMode> {
    value.and_then(Value::as_str).and_then(WorkspaceMode::from_wire)
}

fn touch_run(runs: &mut IndexMap<String, Run>, task_runs: &mut IndexMap<String, Vec<String>>, run_id: String, task_id: Option<String>, status: &str) {
    if let Some(run) = runs.get_mut(&run_id) {
        run.status = status.to_string();
        return;
    }
    runs.insert(run_id.clone(), Run { status: status.to_string() });
    if let Some(task_id) = task_id {
        task_runs.entry(task_id).or_default().push(run_id);
    }
}

pub fn project(events: &[LoggedEvent]) -> Projection {
    let mut runs: IndexMap<String, Run> = IndexMap::new();
    let mut task_runs: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut approvals: IndexMap<String, DerivedAttention> = IndexMap::new();
    let mut resolved: HashSet<String> = HashSet::new();
    let mut stalled_reason: IndexMap<String, String> = IndexMap::new();
    let mut interrupted_reason: IndexMap<String, String> = IndexMap::new();
    let mut pauses: IndexMap<String, (String, bool)> = IndexMap::new();
    let mut files: IndexMap<String, (f64, f64)> = IndexMap::new();
    let mut commits: HashSet<String> = HashSet::new();
    let mut branch_change: Option<(f64, f64, f64)> = None;
    let mut forge_runs: HashSet<String> = HashSet::new();
    let mut stats = WorkstreamStats::default();
    let mut integrated = false;
    let mut archived = false;
    let mut archived_changed = false;
    let mut finished_since_decision = false;
    let mut imported = false;
    let mut imported_status: Option<&'static str> = None;
    let mut imported_stats: Option<Value> = None;
    let mut change_request: Option<ChangeLink> = None;
    let mut workspace = WorkspaceState {
        head_sha: None,
        pr_status: None,
        unpushed: None,
        branch_base_sha: None,
        repo_ready: true,
        workspace_mode: None,
        ci: None,
    };
    let mut discoveries: IndexMap<String, DerivedAttention> = IndexMap::new();
    let mut tool_approvals: HashSet<String> = HashSet::new();
    let mut step: Option<String> = None;
    let mut run_steps: IndexMap<String, Value> = IndexMap::new();

    let end_run = |runs: &mut IndexMap<String, Run>,
                   task_runs: &mut IndexMap<String, Vec<String>>,
                   approvals: &mut IndexMap<String, DerivedAttention>,
                   tool_approvals: &HashSet<String>,
                   run_id: String,
                   status: &str| {
        approvals.retain(|id, approval| !(tool_approvals.contains(id) && approval.run_id.as_deref() == Some(run_id.as_str())));
        touch_run(runs, task_runs, run_id, None, status);
    };

    let empty = Map::new();
    for event in events {
        let p = event.payload.as_object().unwrap_or(&empty);
        let run_id = || key(p.get("runId"));
        match event.kind.as_str() {
            "run.queued" => touch_run(&mut runs, &mut task_runs, run_id(), js::to_string(p.get("taskId")), "queued"),
            "run.leased" => {
                touch_run(&mut runs, &mut task_runs, run_id(), None, "leased");
                if p.get("worktree") == Some(&json!("")) {
                    forge_runs.insert(run_id());
                }
            }
            "run.started" => touch_run(&mut runs, &mut task_runs, run_id(), None, "running"),
            "run.completed" => {
                end_run(&mut runs, &mut task_runs, &mut approvals, &tool_approvals, run_id(), "completed");
                let measured = match p.get("branchDiffstat") {
                    Some(value) if !value.is_null() => Some(value),
                    _ if forge_runs.contains(&run_id()) => p.get("diffstat"),
                    _ => None,
                };
                if let Some(measured) = measured.filter(|measured| measured.get("files").is_some_and(Value::is_number)) {
                    branch_change = Some((
                        measured["files"].as_f64().unwrap_or(0.0),
                        number_or_zero(measured.get("additions")),
                        number_or_zero(measured.get("deletions")),
                    ));
                }
            }
            "run.failed" => end_run(&mut runs, &mut task_runs, &mut approvals, &tool_approvals, run_id(), "failed"),
            "run.cancelled" | "run.stop.requested" => {
                end_run(&mut runs, &mut task_runs, &mut approvals, &tool_approvals, run_id(), "cancelled")
            }
            "run.status.baselined" => touch_run(&mut runs, &mut task_runs, run_id(), None, &js_string(p.get("status"))),
            "run.stalled" => {
                end_run(&mut runs, &mut task_runs, &mut approvals, &tool_approvals, run_id(), "stalled");
                stalled_reason.insert(run_id(), string_or(p.get("reason"), "lease expired"));
            }
            "run.interrupted" => {
                if p.get("leaseKept") != Some(&Value::Bool(true)) {
                    touch_run(&mut runs, &mut task_runs, run_id(), None, "recovering");
                }
                interrupted_reason.insert(run_id(), string_or(p.get("reason"), "the run was interrupted"));
            }
            "run.resumed" => {
                touch_run(&mut runs, &mut task_runs, run_id(), None, "leased");
                interrupted_reason.shift_remove(&run_id());
            }
            "run.paused" => {
                end_run(&mut runs, &mut task_runs, &mut approvals, &tool_approvals, run_id(), "paused");
                let limit = js::trim(&string_or(p.get("limit"), "")).to_string();
                pauses.insert(run_id(), (limit, p.get("autoContinue") == Some(&Value::Bool(true))));
            }
            "run.continued" => touch_run(&mut runs, &mut task_runs, run_id(), None, "continued"),
            "approval.requested" => {
                let approval_id = key(p.get("approvalId"));
                if p.get("action") == Some(&json!("tool")) {
                    tool_approvals.insert(approval_id.clone());
                }
                approvals.insert(
                    approval_id.clone(),
                    DerivedAttention {
                        dedupe_key: format!("approval:{}", js_string(p.get("approvalId"))),
                        kind: "approval",
                        severity: string_or(p.get("severity"), "normal"),
                        title: js::to_string(p.get("title")).unwrap_or_default(),
                        detail: string_or(p.get("detail"), ""),
                        action: "approve",
                        approval_id: js::to_string(p.get("approvalId")),
                        run_id: js::to_string(p.get("runId")),
                    },
                );
            }
            "approval.resolved" => {
                approvals.shift_remove(&key(p.get("approvalId")));
                resolved.insert(format!("approval:{}", js_string(p.get("approvalId"))));
            }
            "attention.resolved" => {
                resolved.insert(js_string(p.get("dedupeKey")));
            }
            "discovery.recorded" => {
                let dedupe_key = format!("discovery:{}", js_string(p.get("projectTaskId")));
                let status = p.get("status").and_then(Value::as_str).unwrap_or("");
                let open = discovery_attention(status);
                if matches!(status, "blocked" | "options_proposed") && js::truthy(p.get("approvalId")) {
                    discoveries.shift_remove(&dedupe_key);
                } else if let Some((title, detail)) = open {
                    resolved.remove(&dedupe_key);
                    discoveries.insert(
                        dedupe_key.clone(),
                        DerivedAttention {
                            dedupe_key,
                            kind: "clarification",
                            severity: "normal".into(),
                            title: title.into(),
                            detail: detail.into(),
                            action: "answer",
                            approval_id: None,
                            run_id: None,
                        },
                    );
                } else {
                    discoveries.shift_remove(&dedupe_key);
                }
            }
            "discovery.decided" => {
                discoveries.shift_remove(&format!("discovery:{}", js_string(p.get("projectTaskId"))));
            }
            "workstream.integrated" => {
                integrated = true;
                finished_since_decision = true;
            }
            "step.status" => step = text(p.get("status")),
            "workstream.imported" => {
                imported = true;
                if let Some(status) = p.get("status").and_then(Value::as_str) {
                    imported_status = WorkstreamStatus::from_wire(status)
                        .map(|parsed| if parsed == WorkstreamStatus::InProgress { WorkstreamStatus::Running } else { parsed })
                        .map(WorkstreamStatus::as_str);
                }
                if let Some(stats) = object_like(p.get("stats")) {
                    imported_stats = Some(stats);
                }
            }
            "workstream.created" => workspace.repo_ready = false,
            "workstream.unpushed.held" => {
                workspace.unpushed = Some(Unpushed {
                    runtime_id: string_or(p.get("runtimeId"), ""),
                    runtime_name: string_or(p.get("runtimeName"), "another computer"),
                    sha: string_or(p.get("sha"), ""),
                    refused: refusal(p.get("refused").and_then(|refused| refused.get("kind"))),
                });
            }
            "workstream.unpushed.cleared" => workspace.unpushed = None,
            "workstream.workspace.chosen" => {
                if workspace.workspace_mode.is_none() {
                    workspace.workspace_mode = workspace_mode(p.get("mode"));
                }
            }
            "workstream.workspace.prepared" => {
                workspace.repo_ready = true;
                if workspace.branch_base_sha.is_none() {
                    workspace.branch_base_sha = text(p.get("branchBaseSha")).filter(|sha| !sha.is_empty());
                }
            }
            "workstream.workspace.failed" => {
                if !workspace.repo_ready {
                    workspace.workspace_mode = None;
                }
            }
            "git.pushed" => {
                if let Some(sha) = text(p.get("sha")).filter(|sha| !sha.is_empty()) {
                    workspace.head_sha = Some(sha);
                }
            }
            "change.observed" => {
                let was_merged = reading_merged(workspace.pr_status.as_ref());
                workspace.pr_status = object_like(p.get("status"));
                if !was_merged && reading_merged(workspace.pr_status.as_ref()) {
                    finished_since_decision = true;
                }
            }
            "ci.observed" => {
                let mut reading = json!({
                    "state": string_or(p.get("state"), ""),
                    "status": text(p.get("status")),
                    "conclusion": text(p.get("conclusion")),
                    "verifiedAt": text(p.get("verifiedAt")),
                });
                if let Some(checks) = p.get("checks").filter(|checks| checks.is_array()) {
                    reading["checks"] = checks.clone();
                }
                workspace.ci = Some(reading);
            }
            "workstream.state.baselined" => {
                workspace.head_sha = text(p.get("headSha"));
                workspace.pr_status = object_like(p.get("prStatus"));
                workspace.unpushed = p.get("unpushed").filter(|held| js::truthy(Some(held))).map(|held| Unpushed {
                    runtime_id: string_or(held.get("runtimeId"), ""),
                    runtime_name: string_or(held.get("runtimeName"), "another computer"),
                    sha: string_or(held.get("sha"), ""),
                    refused: refusal(held.get("refused")),
                });
                workspace.branch_base_sha = text(p.get("branchBaseSha"));
                workspace.repo_ready = p.get("repoReady") == Some(&Value::Bool(true));
                workspace.workspace_mode = workspace_mode(p.get("workspaceMode"));
            }
            "workstream.archived" => {
                archived = true;
                archived_changed = true;
                finished_since_decision = false;
            }
            "workstream.unarchived" => {
                archived = false;
                archived_changed = true;
                finished_since_decision = false;
            }
            "change.opened" => {
                change_request = Some(ChangeLink {
                    provider: js_string(p.get("provider")),
                    number: js_to_number(p.get("number")),
                    url: js_string(p.get("url")),
                });
            }
            "file.changed" => {
                files.insert(key(p.get("path")), (number_or_zero(p.get("additions")), number_or_zero(p.get("deletions"))));
            }
            "git.commit" => {
                commits.insert(key(p.get("sha")));
            }
            "test.result" => match p.get("status").and_then(Value::as_str) {
                Some("passed") => stats.tests_passed += 1.0,
                Some("failed") => stats.tests_failed += 1.0,
                _ => {}
            },
            "run.steps" => {
                run_steps.insert(run_id(), p.get("steps").cloned().unwrap_or_else(|| json!([])));
            }
            "run.progress" => {
                if let Some(step) = p.get("step").and_then(Value::as_f64) {
                    stats.steps_done = stats.steps_done.max(step);
                }
                if let Some(total) = p.get("total").and_then(Value::as_f64) {
                    stats.steps_total = stats.steps_total.max(total);
                }
            }
            _ => {}
        }
    }

    let latest_run_id = runs.keys().last().cloned();
    let mut failures = Vec::new();
    for (task_id, run_ids) in &task_runs {
        let Some(last_id) = run_ids.last() else { continue };
        if Some(last_id) != latest_run_id.as_ref() {
            continue;
        }
        let Some(last) = runs.get(last_id) else { continue };
        if !matches!(last.status.as_str(), "failed" | "stalled" | "paused") {
            continue;
        }
        let dedupe_key = format!("run-failed:{last_id}");
        if resolved.contains(&dedupe_key) {
            continue;
        }
        if last.status == "paused" {
            let pause = pauses.get(last_id);
            if pause.is_some_and(|(_, auto_continue)| *auto_continue) {
                continue;
            }
            let limit = pause.map(|(limit, _)| limit.as_str()).filter(|limit| !limit.is_empty()).unwrap_or("usage limit");
            failures.push(DerivedAttention {
                dedupe_key,
                kind: "failure",
                severity: "normal".into(),
                title: format!("Run paused on the {limit}"),
                detail: PAUSE_ATTENTION_DETAIL.into(),
                action: "retry",
                approval_id: None,
                run_id: Some(last_id.clone()),
            });
            continue;
        }
        let stalled = last.status == "stalled";
        let detail = if stalled {
            let reason = stalled_reason
                .get(last_id)
                .or_else(|| interrupted_reason.get(last_id))
                .map_or("The worker stopped responding", String::as_str);
            if reason.to_lowercase().contains("resume this run") {
                reason.to_string()
            } else {
                format!("{reason}. Resume this run to continue from its last checkpoint.")
            }
        } else {
            format!("Task {task_id} did not complete")
        };
        failures.push(DerivedAttention {
            dedupe_key,
            kind: "failure",
            severity: if stalled { "urgent" } else { "normal" }.into(),
            title: if stalled { "Run stalled" } else { "Run failed" }.into(),
            detail,
            action: "retry",
            approval_id: None,
            run_id: Some(last_id.clone()),
        });
    }

    let some = |status: &str| runs.values().any(|run| run.status == status);

    let held_elsewhere: Vec<DerivedAttention> = match &workspace.unpushed {
        Some(unpushed) if !some("running") && !some("leased") => vec![match unpushed.refused {
            Some(refused) => {
                let (title, detail) = unpushed_refused_attention(&unpushed.runtime_name, &unpushed.sha, refused);
                DerivedAttention {
                    dedupe_key: format!("unpushed-refused:{}", unpushed.sha),
                    kind: "failure",
                    severity: "urgent".into(),
                    title,
                    detail,
                    action: "push",
                    approval_id: None,
                    run_id: None,
                }
            }
            None => DerivedAttention {
                dedupe_key: format!("unpushed:{}", unpushed.sha),
                kind: "failure",
                severity: "normal".into(),
                title: format!("Unpushed commits on {}", unpushed.runtime_name),
                detail: unpushed_attention_detail(&unpushed.runtime_name, &unpushed.sha),
                action: "discard",
                approval_id: None,
                run_id: None,
            },
        }],
        _ => Vec::new(),
    };

    let attentions: Vec<DerivedAttention> = approvals
        .values()
        .filter(|item| !resolved.contains(&item.dedupe_key))
        .cloned()
        .chain(failures)
        .chain(held_elsewhere)
        .chain(discoveries.values().filter(|item| !resolved.contains(&item.dedupe_key)).cloned())
        .collect();

    let waiting_on_pause = runs.values().last().is_some_and(|run| run.status == "paused");

    let mut status = if imported { imported_status.unwrap_or("running") } else { "queued" };
    if let Some(step) = step.as_deref() {
        status = match step {
            "running" => "running",
            "completed" => "done",
            "failed" => "failed",
            "cancelled" => "cancelled",
            _ => "queued",
        };
    } else if integrated {
        status = "done";
    } else if !attentions.is_empty() {
        status = "needs_action";
    } else if some("running") || some("leased") || some("recovering") {
        status = "running";
    } else if some("queued") || waiting_on_pause {
        status = "queued";
    } else if some("completed") {
        status = "ready_to_merge";
    } else if some("cancelled") {
        status = "cancelled";
    }

    let summed = (files.len() as f64, files.values().map(|f| f.0).sum::<f64>(), files.values().map(|f| f.1).sum::<f64>());
    let change = branch_change.unwrap_or_else(|| {
        if summed.0 > 0.0 {
            summed
        } else {
            let imported = |field: &str| number_or_zero(imported_stats.as_ref().and_then(|stats| stats.get(field)));
            (imported("filesChanged"), imported("additions"), imported("deletions"))
        }
    });
    stats.files_changed = change.0;
    stats.additions = change.1;
    stats.deletions = change.2;
    stats.commits = commits.len() as f64;

    Projection {
        status,
        archived,
        archived_changed,
        finished_since_decision,
        attentions,
        stats,
        change_request,
        workspace,
        run_statuses: runs
            .into_iter()
            .map(|(id, run)| (id, if run.status == "continued" { "paused".to_string() } else { run.status }))
            .collect(),
        run_steps,
    }
}

pub fn attention_id(dedupe_key: &str) -> String {
    let digest = Sha1::digest(dedupe_key.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("att_{}", &hex[..12])
}

pub async fn lock_workstream(tx: &mut PgConnection, workstream_id: &str) -> sqlx::Result<()> {
    sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 0))").bind(workstream_id).execute(tx).await?;
    Ok(())
}

fn observed_change_link(status: Option<&Value>) -> Option<ChangeLink> {
    let status = status?;
    let url = status.get("url").and_then(Value::as_str).unwrap_or("").to_string();
    let number = js_to_number(status.get("number"));
    let valid = number.is_finite() && number > 0.0;
    if url.is_empty() && !valid {
        return None;
    }
    Some(ChangeLink { url, number: if valid { number } else { 0.0 }, provider: status.get("provider").and_then(Value::as_str).unwrap_or("").to_string() })
}

fn reading_merged(status: Option<&Value>) -> bool {
    let Some(status) = status else { return false };
    change_merged(status.get("state").and_then(Value::as_str), status.get("merged").and_then(Value::as_bool).unwrap_or(false))
}

fn run_is_live(status: &str) -> bool {
    matches!(status, "queued" | "leased" | "running" | "recovering" | "pending_approval" | "paused" | "stalled")
}

fn finish_archive_reason(projection: &Projection, kind: Option<&str>, stored_archived: bool, linked: bool) -> Option<&'static str> {
    let status = if kind == Some("investigation") && projection.status == "ready_to_merge" { "done" } else { projection.status };
    let archived = if projection.archived_changed { projection.archived } else { stored_archived };
    let (state, merged) = match projection.workspace.pr_status.as_ref() {
        Some(status) => (status.get("state").and_then(Value::as_str), status.get("merged").and_then(Value::as_bool).unwrap_or(false)),
        None => (None, false),
    };
    let (open_change, change_closed) = linked_change_flags(linked, state, merged);
    auto_archive_reason(&AutoArchiveInput {
        status: status.to_owned(),
        archived,
        archive_decided: projection.archived_changed && !projection.finished_since_decision,
        change_merged: reading_merged(projection.workspace.pr_status.as_ref())
            && reaction(WorkstreamKind::from_stored(kind), Role::Subject, SignalKind::PrMerged) == Reaction::Archive,
        live_run: projection.run_statuses.iter().any(|(_, status)| run_is_live(status)),
        unpushed: projection.workspace.unpushed.is_some(),
        open_change,
        change_closed,
        attention_count: projection.attentions.len() as i64,
    })
}

/// Why a workstream is projected again: the events just recorded, and whose they are.
pub struct Cause<'a> {
    pub actor_id: &'a str,
    pub happened: &'a [&'a str],
}

struct Ended {
    dedupe_key: String,
    run_id: Option<String>,
    kind: String,
    title: String,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// Stores the workstream's attention items. One that goes on waiting keeps its time, and one that is over goes to the history.
async fn store_attention(tx: &mut PgConnection, workstream_id: &str, items: &[DerivedAttention], (was_archived, archived): (bool, bool), cause: &Cause<'_>) -> sqlx::Result<()> {
    let keys: Vec<&str> = items.iter().map(|item| item.dedupe_key.as_str()).collect();
    let read = |row: &sqlx::postgres::PgRow| -> sqlx::Result<Ended> {
        Ok(Ended { dedupe_key: row.try_get("dedupe_key")?, run_id: row.try_get("run_id")?, kind: row.try_get("kind")?, title: row.try_get("title")?, created_at: row.try_get("created_at")? })
    };
    if !was_archived {
        let ended = sqlx::query(
            "select dedupe_key, run_id, kind, title, created_at from attention_items
              where workstream_id = $1 and approval_id is null and ($3 or not dedupe_key = any($2)) order by created_at, dedupe_key",
        )
        .bind(workstream_id)
        .bind(&keys)
        .bind(archived)
        .fetch_all(&mut *tx)
        .await?;
        for ended in ended.iter().map(read) {
            let ended = ended?;
            let wait = Wait { kind: ended.kind.clone(), ..Wait::default() };
            let decision = attention_decision(attention_kind(&wait), cause.happened, archived);
            sqlx::query(
                "insert into resolved_attention_items (id, workstream_id, run_id, dedupe_key, kind, title, decision, created_at, resolved_by) values ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(new_id("ratt"))
            .bind(workstream_id)
            .bind(&ended.run_id)
            .bind(&ended.dedupe_key)
            .bind(&ended.kind)
            .bind(&ended.title)
            .bind(decision.as_str())
            .bind(ended.created_at)
            .bind(cause.actor_id)
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query("delete from attention_items where workstream_id = $1 and not dedupe_key = any($2)").bind(workstream_id).bind(&keys).execute(&mut *tx).await?;
    for item in items {
        sqlx::query(
            "insert into attention_items as known
               (id, workstream_id, run_id, dedupe_key, kind, severity, title, detail, action, approval_id)
             values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
             on conflict (dedupe_key) do update set
               run_id = excluded.run_id, kind = excluded.kind, severity = excluded.severity, title = excluded.title, detail = excluded.detail, action = excluded.action,
               created_at = case when known.title = excluded.title then known.created_at else excluded.created_at end",
        )
        .bind(attention_id(&item.dedupe_key))
        .bind(workstream_id)
        .bind(&item.run_id)
        .bind(&item.dedupe_key)
        .bind(item.kind)
        .bind(&item.severity)
        .bind(&item.title)
        .bind(&item.detail)
        .bind(item.action)
        .bind(&item.approval_id)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

pub async fn refresh_workstream(tx: &mut PgConnection, workstream_id: &str, cause: &Cause<'_>) -> sqlx::Result<Option<i64>> {
    lock_workstream(tx, workstream_id).await?;
    let rows: Vec<(i64, String, Value)> = sqlx::query_as(&format!(
        "select seq, type, payload from events where workstream_id = $1 and {PROJECTION_EVENT_FILTER} order by seq asc"
    ))
    .bind(workstream_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut version = rows.last().map_or(0, |row| row.0);
    let events: Vec<LoggedEvent> = rows.into_iter().map(|(_, kind, payload)| LoggedEvent { kind, payload }).collect();
    let projection = project(&events);
    let ws = &projection.workspace;
    let link = projection.change_request.clone().or_else(|| observed_change_link(ws.pr_status.as_ref()));
    let pr_number = link.as_ref().map(|link| link.number).filter(|number| *number != 0.0 && !number.is_nan()).map(js::number);
    let stored = sqlx::query("select kind, archived from workstreams where id = $1").bind(workstream_id).fetch_optional(&mut *tx).await?;
    let mut archived_changed = projection.archived_changed;
    let mut archived = projection.archived;
    let mut recorded = None;
    let mut was_archived = false;
    if let Some(row) = stored {
        let kind: Option<String> = row.try_get("kind")?;
        let stored_archived: bool = row.try_get("archived")?;
        was_archived = stored_archived;
        let linked = link.as_ref().is_some_and(|link| !link.url.is_empty() || (link.number.is_finite() && link.number > 0.0));
        let mut finished = finish_archive_reason(&projection, kind.as_deref(), stored_archived, linked);
        if finished.is_some() && owed_messages::starts_next(tx, workstream_id, projection.status == "cancelled").await? {
            finished = None;
        }
        if let Some(reason) = finished {
            let seq: i64 = sqlx::query_scalar(
                "insert into events (workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
                 values ($1, null, 'workstream.archived', $2::jsonb, 'system', now(), 'workstream', $1, null)
                 returning seq",
            )
            .bind(workstream_id)
            .bind(json!({ "reason": reason }))
            .fetch_one(&mut *tx)
            .await?;
            archived_changed = true;
            archived = true;
            version = seq;
            recorded = Some(seq);
        }
    }

    sqlx::query(
        "update workstreams
            set status = case when kind = 'investigation' and $2::text = 'ready_to_merge' then 'done' else $2::text end, stats = $3::jsonb, updated_at = now(),
                pr_url = coalesce($4, pr_url),
                pr_number = coalesce($5::text::integer, pr_number),
                pr_provider = coalesce($6, pr_provider),
                archived = case when $7 then $8 else archived end,
                version = $9,
                head_sha = $10, pr_status = $11::jsonb,
                unpushed_runtime_id = $12, unpushed_sha = $13, unpushed_refused = $14,
                branch_base_sha = $15, repo_ready = $16, workspace_mode = $17, ci_status = $18::jsonb
          where id = $1",
    )
    .bind(workstream_id)
    .bind(projection.status)
    .bind(projection.stats.to_json())
    .bind(link.as_ref().map(|link| link.url.clone()).filter(|url| !url.is_empty()))
    .bind(pr_number)
    .bind(link.as_ref().map(|link| link.provider.clone()).filter(|provider| !provider.is_empty()))
    .bind(archived_changed)
    .bind(archived)
    .bind(version)
    .bind(&ws.head_sha)
    .bind(&ws.pr_status)
    .bind(ws.unpushed.as_ref().map(|held| held.runtime_id.clone()))
    .bind(ws.unpushed.as_ref().map(|held| held.sha.clone()))
    .bind(ws.unpushed.as_ref().and_then(|held| held.refused).map(PushRefusalKind::as_str))
    .bind(&ws.branch_base_sha)
    .bind(ws.repo_ready)
    .bind(ws.workspace_mode.map(WorkspaceMode::as_str))
    .bind(&ws.ci)
    .execute(&mut *tx)
    .await?;

    if !projection.run_statuses.is_empty() {
        let (ids, statuses): (Vec<String>, Vec<String>) = projection.run_statuses.iter().cloned().unzip();
        sqlx::query(
            "update runs r set status = v.status
               from (select unnest($2::text[]) as id, unnest($3::text[]) as status) v
              where r.id = v.id and r.workstream_id = $1 and r.status is distinct from v.status",
        )
        .bind(workstream_id)
        .bind(ids)
        .bind(statuses)
        .execute(&mut *tx)
        .await?;
    }
    if !projection.run_steps.is_empty() {
        let (ids, plans): (Vec<&String>, Vec<&Value>) = projection.run_steps.iter().unzip();
        for (table, of) in [("runs", "workstream_id"), ("node_turns", "step_workstream_id")] {
            sqlx::query(&format!(
                "update {table} r set steps = v.steps
                   from (select unnest($2::text[]) as id, unnest($3::jsonb[]) as steps) v
                  where r.id = v.id and r.{of} = $1 and r.steps is distinct from v.steps"
            ))
            .bind(workstream_id)
            .bind(&ids)
            .bind(&plans)
            .execute(&mut *tx)
            .await?;
        }
    }
    let is_archived = if archived_changed { archived } else { was_archived };
    store_attention(tx, workstream_id, &projection.attentions, (was_archived, is_archived), cause).await?;
    review_handoffs::release(tx, workstream_id, cause.actor_id).await?;
    Ok(recorded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(list: &[(&str, Value)]) -> Vec<LoggedEvent> {
        list.iter().map(|(kind, payload)| LoggedEvent { kind: kind.to_string(), payload: payload.clone() }).collect()
    }

    #[test]
    fn attention_ids_hash_the_dedupe_key() {
        assert_eq!(attention_id("approval:apv_1").len(), 16);
        assert!(attention_id("x").starts_with("att_11f6ad8ec52a"));
    }

    #[test]
    fn finished_work_is_archived_unless_someone_still_wants_it() {
        let done = project(&events(&[("workstream.integrated", json!({ "branch": "b" }))]));
        assert_eq!(finish_archive_reason(&done, None, false, false), Some("finished: done"));
        assert_eq!(finish_archive_reason(&done, None, true, false), None);
        let mut restored = done.clone();
        restored.archived = false;
        restored.archived_changed = true;
        restored.finished_since_decision = false;
        assert_eq!(finish_archive_reason(&restored, None, false, false), None);

        let held = project(&events(&[
            ("workstream.unpushed.held", json!({ "runtimeId": "rt", "runtimeName": "Box", "sha": "abc" })),
            ("workstream.integrated", json!({ "branch": "b" })),
        ]));
        assert_eq!(finish_archive_reason(&held, None, false, false), None);

        let investigation = project(&events(&[
            ("run.queued", json!({ "runId": "r", "taskId": "t" })),
            ("run.completed", json!({ "runId": "r" })),
        ]));
        assert_eq!(investigation.status, "ready_to_merge");
        assert_eq!(finish_archive_reason(&investigation, Some("investigation"), false, false), Some("finished: done"));
        assert_eq!(finish_archive_reason(&investigation, None, false, false), None);

        let live = project(&events(&[
            ("run.queued", json!({ "runId": "r", "taskId": "t" })),
            ("run.started", json!({ "runId": "r" })),
        ]));
        assert_eq!(finish_archive_reason(&live, None, false, false), None);

        let cancelled = project(&events(&[
            ("run.queued", json!({ "runId": "r", "taskId": "t" })),
            ("run.cancelled", json!({ "runId": "r" })),
        ]));
        assert_eq!(finish_archive_reason(&cancelled, None, false, false), Some("finished: cancelled"));
        assert_eq!(finish_archive_reason(&cancelled, None, false, true), None);
    }

    #[test]
    fn a_merged_change_archives_its_work_before_the_mirror_catches_up() {
        let merged = || ("change.observed", json!({ "status": { "number": 7, "url": "u", "state": "closed", "merged": true } }));
        let completed = [("run.queued", json!({ "runId": "r", "taskId": "t" })), ("run.completed", json!({ "runId": "r" }))];
        let ready = project(&events(&completed));
        assert_eq!(ready.status, "ready_to_merge");
        assert_eq!(finish_archive_reason(&ready, None, false, true), None);

        let mut log = completed.to_vec();
        log.push(merged());
        let merged_work = project(&events(&log));
        assert_eq!(merged_work.status, "ready_to_merge", "not integrated yet");
        assert_eq!(finish_archive_reason(&merged_work, None, false, true), Some("finished: merged"));
        assert_eq!(finish_archive_reason(&merged_work, Some("discovery"), false, true), None);

        let live = project(&events(&[("run.queued", json!({ "runId": "r", "taskId": "t" })), ("run.started", json!({ "runId": "r" })), merged()]));
        assert_eq!(finish_archive_reason(&live, None, false, true), None);

        let restored_then_merged = project(&events(&[completed[0].clone(), completed[1].clone(), ("workstream.unarchived", json!({})), merged()]));
        assert_eq!(finish_archive_reason(&restored_then_merged, None, false, true), Some("finished: merged"));
        let merged_then_restored = project(&events(&[completed[0].clone(), completed[1].clone(), merged(), ("workstream.archived", json!({})), ("workstream.unarchived", json!({}))]));
        assert_eq!(finish_archive_reason(&merged_then_restored, None, false, true), None);
        let done_after_restore = project(&events(&[("workstream.unarchived", json!({})), ("workstream.integrated", json!({ "branch": "b" }))]));
        assert_eq!(finish_archive_reason(&done_after_restore, None, false, false), Some("finished: done"));
    }

    #[test]
    fn a_failure_counts_only_while_its_run_is_the_latest() {
        let failed = project(&events(&[
            ("run.queued", json!({ "runId": "r1", "taskId": "t1" })),
            ("run.failed", json!({ "runId": "r1", "error": "boom" })),
        ]));
        assert_eq!(failed.status, "needs_action");
        assert_eq!(failed.attentions[0].detail, "Task t1 did not complete");
        let retried = project(&events(&[
            ("run.queued", json!({ "runId": "r1", "taskId": "t1" })),
            ("run.failed", json!({ "runId": "r1", "error": "boom" })),
            ("run.queued", json!({ "runId": "r2", "taskId": "t2" })),
        ]));
        assert_eq!((retried.status, retried.attentions.len()), ("queued", 0));
    }

    #[test]
    fn a_step_workstream_follows_its_node_turn() {
        let step = |states: &[&str]| {
            let list: Vec<(&str, Value)> = states.iter().map(|state| ("step.status", json!({ "turnId": "nturn_1", "status": state }))).collect();
            project(&events(&list)).status
        };
        assert_eq!(step(&["queued"]), "queued");
        assert_eq!(step(&["queued", "running"]), "running");
        assert_eq!(step(&["queued", "running", "completed"]), "done");
        assert_eq!(step(&["queued", "running", "failed"]), "failed");
        assert_eq!(step(&["queued", "cancelled"]), "cancelled");
    }
}
