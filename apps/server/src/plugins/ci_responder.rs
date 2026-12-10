//! The CI plugin (`autopilot.ci-responder`): what to do when CI goes red, on
//! a repository's default branch or on a ticket's branch. Port of
//! `plugins/ci-responder` and its domain module (`ci-responder.ts`).
//!
//! Detection, deduplication and dispatch only. The workflow decides whether
//! anything happens. A red default branch is an external event: the Main
//! branch CI trigger publishes `ci.status_changed`, only for a project whose
//! workflow lists it, and a link carries it to Engineering, which opens one
//! fix workstream. A red ticket branch is an output of the Engineering node
//! that owns the ticket (`ci.failed`), published only when a link carries it
//! out of that node. With no link nothing starts.
//!
//! One broken default branch has one fix in flight; when the branch is green
//! again the fix is closed, and a fix that finishes while it is still red is
//! handed to a person instead of started again (issue #354). The red commit
//! is tied to the merged pull request that produced it; a red default branch
//! no merge explains is reported to a person rather than guessed at, unless
//! the Main branch CI trigger is set to any red head. A red ticket branch is
//! sent on once per failing commit and at most the Engineering node's
//! `ci-attempts` times, then to a person.
//!
//! The signed webhook (`POST /api/hooks/ci`) is the trigger; a backup poll
//! ([`poll_loop`]) catches a delivery that never arrived. Engineering's own
//! `ticket.ready` and `ci.failed` handlers are the server's
//! (`workflow_dispatch`, `domain::ci_responder`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::project_workflow::{project_workflow, ProjectWorkflow, ProjectWorkflowNode, ProjectWorkflowSource};
use autopilot_contracts::workflow_events::{builtin_node_containers, link_trigger, node_agent_ref, node_config};
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::Row;

use super::native::{plugin_enabled, NativeBinding, NativePlugin, NativeStorage, WorkflowCall};
use crate::domain::ci_responder::{clip, failure_sections, redact_secrets, BRANCH_ATTEMPTS, CI_FAILED_EVENT, LOG_CHARS, OBJECTIVE_CHARS};
use crate::domain::hosted_commands::Reach;
use crate::domain::providers::parse_repo_slug;
use crate::domain::workflow_dispatch::{builtin_agent, deliver_workflow_event, open_engineering, WorkflowEvent};
use crate::plugin_host::PluginHost;

/// The plugin a project opts into. Installing it does not add the node.
pub const CI_PLUGIN_ID: &str = "autopilot.ci-responder";
/// The CI fix node of workflows saved before Engineering took `ci.status_changed` itself.
pub const CI_AGENT: &str = "autopilot.ci-responder/fix";
/// The trigger a project lists to have its default branch's CI published.
pub const CI_MAIN_TRIGGER: &str = "autopilot.ci-responder/main";
/// The Engineering option that bounds how often `ci.failed` is sent for one ticket.
pub const CI_ATTEMPTS_OPTION: &str = "ci-attempts";
pub const CI_STATUS_EVENT: &str = "ci.status_changed";
/// The actor recorded on the ticket, the run and the archive.
pub const CI_RESPONDER_ACTOR: &str = "ci-responder";
/// The backup read of watched default branches; `CI_RESPONDER_POLL_MS` overrides it, `0` turns it off.
pub const CI_POLL_MS: u64 = 15 * 60 * 1000;

const WATCHES: &str = "watches";
const READINGS: &str = "readings";
const BRANCHES: &str = "branches";
const FAILURES: &[&str] = &["failure", "failed", "timed_out", "startup_failure", "action_required"];
const SUCCESSES: &[&str] = &["success", "passed"];
const ENDED: &[&str] = &["done", "failed", "cancelled"];
/// Workstreams whose engineer has handed the branch on: a red branch there is sent back.
const HANDED_ON: &[&str] = &["ready_for_review", "ready_to_merge"];
const ACTIVE_RUN: &str = "('pending_approval','queued','leased','running','recovering','paused','stalled')";

fn engineering_agent() -> &'static str {
    builtin_agent("engineering").unwrap_or("autopilot.engineering/agent")
}

/// The interval of the backup poll, in milliseconds; 0 is off.
pub fn ci_poll_interval_ms(raw: Option<&str>) -> u64 {
    match raw.map(str::trim).filter(|raw| !raw.is_empty()) {
        None => CI_POLL_MS,
        Some(raw) => raw.parse::<f64>().ok().filter(|ms| ms.is_finite() && *ms >= 0.0).map_or(CI_POLL_MS, |ms| ms.floor() as u64),
    }
}

/* ── Signals and decisions ─────────────────────────────────────────────── */

/// One reading of a branch head: `failed`, `passed`, `running` or `pending`.
#[derive(Debug, Clone, PartialEq)]
pub struct CiSignal {
    pub status: String,
    pub sha: String,
    /// The failing runs (`FailingRun`): `{ id, name, conclusion, url, log }`.
    pub runs: Vec<Value>,
}

fn signal_status(status: &str) -> bool {
    matches!(status, "failed" | "passed" | "running" | "pending")
}

/// `signalFromScope`: a head rollup as the responder decides on it. A skipped or cancelled rollup is neither.
pub fn signal_from_scope(scope: &Value) -> Option<CiSignal> {
    let status = scope.get("status").and_then(Value::as_str).filter(|status| signal_status(status))?;
    let runs = scope
        .get("checks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|check| check.get("status").and_then(Value::as_str) == Some("failed") && truthy(check.get("runId")))
        .map(|check| {
            json!({
                "id": js_string(check.get("runId")),
                "name": check.get("name").cloned().unwrap_or(Value::Null),
                "conclusion": null,
                "url": check.get("url").cloned().unwrap_or(Value::Null),
                "log": null,
            })
        })
        .collect();
    Some(CiSignal { status: status.to_string(), sha: scope.get("sha").and_then(Value::as_str).unwrap_or_default().to_string(), runs })
}

/// `signalFromStatusPayload`: the signal a delivered `ci.status_changed` carries.
pub fn signal_from_status_payload(payload: &Value) -> Option<CiSignal> {
    let status = payload.get("status").and_then(Value::as_str).filter(|status| signal_status(status))?;
    Some(CiSignal {
        status: status.to_string(),
        sha: payload.get("sha").and_then(Value::as_str).unwrap_or_default().to_string(),
        runs: payload.get("runs").and_then(Value::as_array).cloned().unwrap_or_default(),
    })
}

/// `logsFromDetail`: failed jobs' logs, redacted and shortened. A missing log stays missing.
pub fn logs_from_detail(detail: &Value) -> Option<String> {
    let jobs: Vec<String> = detail
        .get("jobs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|job| job.get("status").and_then(Value::as_str) == Some("failed") && job.get("log").and_then(Value::as_str).is_some_and(|log| !log.is_empty()))
        .take(3)
        .map(|job| {
            let name = job.get("name").and_then(Value::as_str).unwrap_or_default();
            format!("{name}\n{}", clip(&redact_secrets(job.get("log").and_then(Value::as_str).unwrap_or_default()), LOG_CHARS))
        })
        .collect();
    (!jobs.is_empty()).then(|| jobs.join("\n\n"))
}

/// `combineSignals`: a webhook failure and a fresh read of the head, as one signal.
/// A green or failed head wins; a webhook failure is kept while the head is still running.
pub fn combine_signals(webhook: Option<CiSignal>, read: Option<CiSignal>) -> Option<CiSignal> {
    if read.as_ref().is_some_and(|read| read.status == "passed" || read.status == "failed") {
        return read;
    }
    match webhook {
        Some(webhook) if webhook.status == "failed" => {
            if read.as_ref().is_some_and(|read| !read.sha.is_empty() && !webhook.sha.is_empty() && read.sha != webhook.sha) {
                return read;
            }
            Some(webhook)
        }
        _ => read,
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flight {
    pub task_id: String,
    pub workstream_id: Option<String>,
    pub sha: String,
    /// `ended` once the workstream finished while the branch was still red.
    pub phase: String,
}

/// One watched default branch: how many fixes were started, the one in flight, the person's ticket.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchState {
    pub attempts: u32,
    pub flight: Option<Flight>,
    pub escalation_task_id: Option<String>,
}

/// `parseWatch`: a stored watch, with anything unreadable left out.
pub fn parse_watch(value: &Value) -> WatchState {
    let flight = value.get("flight").filter(|flight| flight.get("taskId").is_some_and(Value::is_string)).map(|flight| Flight {
        task_id: flight["taskId"].as_str().unwrap_or_default().to_string(),
        workstream_id: flight.get("workstreamId").and_then(Value::as_str).map(str::to_string),
        sha: flight.get("sha").and_then(Value::as_str).unwrap_or_default().to_string(),
        phase: if flight.get("phase").and_then(Value::as_str) == Some("ended") { "ended" } else { "open" }.to_string(),
    });
    WatchState {
        attempts: value.get("attempts").and_then(Value::as_f64).filter(|n| *n > 0.0).map_or(0, |n| n as u32),
        flight,
        escalation_task_id: value.get("escalationTaskId").and_then(Value::as_str).map(str::to_string),
    }
}

/// A fix workstream's state, as far as the responder cares.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkstreamSnap {
    pub status: String,
    pub archived: bool,
}

pub fn is_ended(workstream: Option<&WorkstreamSnap>) -> bool {
    workstream.is_some_and(|ws| ws.archived || ENDED.contains(&ws.status.as_str()))
}

/// `withEndedFlight`: a flight whose workstream has finished is no longer the fix in flight.
pub fn with_ended_flight(mut watch: WatchState, workstream: Option<&WorkstreamSnap>) -> WatchState {
    if let Some(flight) = watch.flight.as_mut() {
        if flight.phase != "ended" && is_ended(workstream) {
            flight.phase = "ended".into();
        }
    }
    watch
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CiAction {
    Dispatch,
    Dedupe,
    Close,
    Escalate,
    Ignore,
    Report,
}

pub fn decide(signal: Option<&CiSignal>, watch: &WatchState) -> CiAction {
    let open = watch.flight.as_ref().is_some_and(|flight| flight.phase == "open");
    let Some(signal) = signal.filter(|signal| signal.status != "running" && signal.status != "pending") else { return CiAction::Ignore };
    if signal.status == "passed" {
        return if watch.flight.is_some() || watch.escalation_task_id.is_some() { CiAction::Close } else { CiAction::Ignore };
    }
    if signal.sha.trim().is_empty() {
        return CiAction::Report;
    }
    if open || watch.escalation_task_id.is_some() {
        return CiAction::Dedupe;
    }
    if watch.attempts >= 1 {
        return CiAction::Escalate;
    }
    CiAction::Dispatch
}

/* ── Briefs ────────────────────────────────────────────────────────────── */

/// The merged pull request whose merge commit is the red head.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeCulprit {
    pub workstream_id: String,
    pub task_id: Option<String>,
    pub title: String,
    pub pr_url: Option<String>,
    pub pr_number: Option<i64>,
}

fn culprit_line(culprit: Option<&MergeCulprit>, sha: &str) -> String {
    let Some(culprit) = culprit else { return String::new() };
    let pr = culprit.pr_number.map_or_else(|| "a pull request".to_string(), |number| format!("#{number}"));
    let url = culprit.pr_url.as_ref().map(|url| format!(" ({url})")).unwrap_or_default();
    let ticket = culprit.task_id.as_ref().map(|id| format!(" (ticket {id})")).unwrap_or_default();
    format!(
        "Culprit: the merge of {pr} \"{}\"{url} at `{}`, from workstream {}{ticket}.",
        culprit.title,
        if sha.is_empty() { "unknown" } else { sha },
        culprit.workstream_id
    )
}

fn short(sha: &str) -> String {
    let short: String = sha.chars().take(7).collect();
    if short.is_empty() { "unknown".into() } else { short }
}

fn title_clip(title: String) -> String {
    autopilot_contracts::js::truncate(&title, 180).to_string()
}

#[derive(Default)]
pub struct BriefInput<'a> {
    pub repository: &'a str,
    pub branch: &'a str,
    pub sha: &'a str,
    pub runs: &'a [Value],
    pub escalated: bool,
    pub culprit: Option<&'a MergeCulprit>,
    /// No merge explains the red head, so no fix is started.
    pub unattributed: bool,
}

/// `fixBrief`: the title and objective of a fix, or of a person's ticket.
pub fn fix_brief(input: &BriefInput<'_>) -> (String, String) {
    let sha = if input.sha.is_empty() { "unknown" } else { input.sha };
    let (title, lead, ask) = if input.unattributed {
        (
            format!("Needs you: {} CI is red with no merge to blame ({})", input.branch, short(input.sha)),
            format!("The default branch of {} (`{}`) is failing at `{sha}`, and no merged pull request has that commit as its merge. No engineer was started.", input.repository, input.branch),
            "Find what turned it red (a direct push, a merge made outside Autopilot, or a flaky check) and decide how to recover.",
        )
    } else if input.escalated {
        (
            format!("Needs you: {} CI is still red ({})", input.branch, short(input.sha)),
            format!("A fix was already attempted for {} `{}` and it is still red at `{sha}`. This needs a person. No further engineer was started.", input.repository, input.branch),
            "Look at the failing run and decide how to recover. Do not start another automatic fix for this breakage.",
        )
    } else {
        (
            format!("Fix {} CI ({})", input.branch, short(input.sha)),
            format!("The default branch of {} (`{}`) is failing at `{sha}`.", input.repository, input.branch),
            "Fix the failure and open a pull request against the default branch. Do not force-push and do not bypass checks. The project's workflow carries the pull request on from there.",
        )
    };
    let (runs, logs) = failure_sections(input.runs);
    let parts = [
        lead,
        culprit_line(input.culprit, input.sha),
        String::new(),
        ask.to_string(),
        String::new(),
        if runs.is_empty() { "No individual failing run was named.".into() } else { format!("Failing runs:\n{runs}") },
        if logs.is_empty() { String::new() } else { format!("\nLogs:\n{logs}") },
    ];
    // Empty parts, the spacers included, are dropped, as `filter((part) => part !== "")` does.
    let objective = redact_secrets(&parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n"));
    (title_clip(title), clip(&objective, OBJECTIVE_CHARS))
}

/// `branchEscalationBrief`: a person's ticket for a ticket branch that stays red.
pub fn branch_escalation_brief(title: &str, branch: &str, sha: &str, workstream_id: &str, attempts: u32, runs: &[Value]) -> (String, String) {
    let (listed, _) = failure_sections(runs);
    let retries = if attempts == 1 { "retry" } else { "retries" };
    let objective = redact_secrets(
        &[
            format!(
                "CI on `{branch}` (workstream {workstream_id}, \"{title}\") is still red at `{}` after {attempts} automatic {retries} by its engineer. No further retry was started.",
                if sha.is_empty() { "unknown" } else { sha }
            ),
            String::new(),
            "Look at the failing run and decide how to recover.".into(),
            String::new(),
            if listed.is_empty() { "No individual failing run was named.".into() } else { format!("Failing runs:\n{listed}") },
        ]
        .join("\n"),
    );
    (title_clip(format!("Needs you: {title} CI is still red ({})", short(sha))), clip(&objective, OBJECTIVE_CHARS))
}

/* ── Webhooks ──────────────────────────────────────────────────────────── */

/// What a forge hook says. A success asks for a fresh read; it is not proof the branch is green.
#[derive(Debug, Clone, PartialEq)]
pub enum HookNotice {
    Ignore,
    Failure { slug: String, branch: String, sha: String, run: Value },
    Recheck { slug: String, branch: String, sha: String },
}

fn trimmed(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string()
}

fn failing_run(id: Option<&Value>, name: &str, conclusion: &str, url: &str, sha: &str, slug: &str) -> Value {
    let run_id = match id {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(Some(value)),
    };
    let url = if !url.is_empty() {
        json!(url)
    } else if !slug.is_empty() && !sha.is_empty() {
        json!(format!("https://github.com/{slug}/commit/{sha}/checks"))
    } else {
        Value::Null
    };
    json!({
        "id": if run_id.is_empty() { sha.to_string() } else { run_id },
        "name": if name.is_empty() { "CI" } else { name },
        "conclusion": conclusion,
        "url": url,
        "log": null,
    })
}

fn notice_for(slug: String, branch: String, default_branch: &str, sha: String, conclusion: &str, run: Value) -> HookNotice {
    if slug.is_empty() || sha.is_empty() || branch.is_empty() || default_branch.is_empty() || branch != default_branch {
        return HookNotice::Ignore;
    }
    if FAILURES.contains(&conclusion) {
        return HookNotice::Failure { slug, branch, sha, run };
    }
    if SUCCESSES.contains(&conclusion) {
        return HookNotice::Recheck { slug, branch, sha };
    }
    HookNotice::Ignore
}

/// `parseHook`: GitHub `workflow_run` and `check_suite`, and a GitLab pipeline hook, as a default-branch notice.
pub fn parse_hook(event: &str, body: &Value) -> HookNotice {
    if !body.is_object() {
        return HookNotice::Ignore;
    }
    let object = |key: &str| body.get(key).filter(|value| value.is_object());
    match event.trim().to_lowercase().as_str() {
        name @ ("workflow_run" | "check_suite") => {
            if trimmed(body.get("action")) != "completed" {
                return HookNotice::Ignore;
            }
            let run = object(name);
            let (Some(run), Some(repository)) = (run, object("repository")) else { return HookNotice::Ignore };
            let slug = trimmed(repository.get("full_name"));
            let sha = trimmed(run.get("head_sha"));
            let conclusion = trimmed(run.get("conclusion")).to_lowercase();
            let failing = if name == "workflow_run" {
                failing_run(run.get("id"), &trimmed(run.get("name")), &conclusion, &trimmed(run.get("html_url")), &sha, &slug)
            } else {
                failing_run(run.get("id"), "check suite", &conclusion, "", &sha, &slug)
            };
            notice_for(slug, trimmed(run.get("head_branch")), &trimmed(repository.get("default_branch")), sha, &conclusion, failing)
        }
        "pipeline hook" | "pipeline" => {
            let (Some(attributes), Some(project)) = (object("object_attributes"), object("project")) else { return HookNotice::Ignore };
            let slug = trimmed(project.get("path_with_namespace"));
            let sha = trimmed(attributes.get("sha"));
            let conclusion = trimmed(attributes.get("status")).to_lowercase();
            let failing = failing_run(attributes.get("id"), "pipeline", &conclusion, &trimmed(attributes.get("url")), &sha, &slug);
            notice_for(slug, trimmed(attributes.get("ref")), &trimmed(project.get("default_branch")), sha, &conclusion, failing)
        }
        _ => HookNotice::Ignore,
    }
}

/// Equal in constant time for equal lengths.
fn mac_equal(presented: &[u8], expected: &[u8]) -> bool {
    presented.len() == expected.len() && presented.iter().zip(expected).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// GitHub signs the raw body (`sha256=` HMAC); GitLab sends the secret in `X-Gitlab-Token`.
/// `header` reads a lower-cased header name.
pub fn verify_hook_signature(body: &[u8], header: impl Fn(&str) -> Option<String>, secret: &str) -> bool {
    let github = header("x-hub-signature-256").unwrap_or_default();
    if let Some(presented) = github.strip_prefix("sha256=") {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
        mac.update(body);
        let expected = hex(&mac.finalize().into_bytes());
        return mac_equal(presented.as_bytes(), expected.as_bytes());
    }
    match header("x-gitlab-token").filter(|token| !token.is_empty()) {
        Some(token) => mac_equal(token.as_bytes(), secret.as_bytes()),
        None => false,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `acceptHook`: check a delivery and parse it. Answers the status and, on a refusal, why.
pub fn accept_hook(secret: Option<&str>, header: impl Fn(&str) -> Option<String>, body: &[u8]) -> Result<HookNotice, (u16, &'static str)> {
    let Some(secret) = secret.map(str::trim).filter(|secret| !secret.is_empty()) else { return Err((503, "The CI hook is not configured.")) };
    if !verify_hook_signature(body, &header, secret) {
        return Err((401, "The hook signature does not match."));
    }
    let payload: Value = serde_json::from_slice(body).map_err(|_| (400, "The hook body is not JSON."))?;
    let event = header("x-github-event").filter(|name| !name.is_empty()).or_else(|| header("x-gitlab-event")).unwrap_or_default();
    Ok(parse_hook(&event, &payload))
}

/* ── Targets ───────────────────────────────────────────────────────────── */

/// What the attribution option of the node a status came from asks for.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum CiAttribution {
    /// A red head a merge explains.
    #[default]
    Merge,
    /// Any red head.
    Any,
}

/// `attributionFrom`: `any` when any of the configs says so, else `merge`.
pub fn attribution_from(configs: &[Option<&Value>]) -> CiAttribution {
    if configs.iter().flatten().any(|config| config.get("attribution").and_then(Value::as_str) == Some("any")) {
        CiAttribution::Any
    } else {
        CiAttribution::Merge
    }
}

/// A watched repository. The workflow decides which ones those are.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CiTarget {
    /// One fix in flight per project repository.
    pub key: String,
    pub project_id: String,
    pub repository_id: String,
    pub repository_name: String,
    pub slug: Option<String>,
    pub branch: String,
    /// The workflow node that subscribed, so the fix leaves that node.
    pub node_id: Option<String>,
    /// The Main branch CI trigger the status is published from.
    pub source_node_id: Option<String>,
    pub attribution: CiAttribution,
}

/// `mainCiNode`: the node a project's default-branch CI is published from, and whether it is the trigger.
pub fn main_ci_node(configuration: &Value) -> Option<(String, bool)> {
    let view = project_workflow(configuration);
    if view.source != ProjectWorkflowSource::Saved {
        return None;
    }
    let agent = |node: &&ProjectWorkflowNode, wanted: &str| node.agent.as_deref() == Some(wanted);
    if let Some(trigger) = view.workflow.nodes.iter().find(|node| agent(node, CI_MAIN_TRIGGER)) {
        return Some((trigger.id.clone(), true));
    }
    view.workflow.nodes.iter().find(|node| agent(node, CI_AGENT)).map(|fix| (fix.id.clone(), false))
}

/// The watched targets a hook names: the same repository slug and default branch.
pub fn targets_for_notice<'a>(targets: &'a [CiTarget], slug: &str, branch: &str) -> Vec<&'a CiTarget> {
    targets.iter().filter(|target| target.slug.as_deref().is_some_and(|known| known.eq_ignore_ascii_case(slug)) && target.branch == branch).collect()
}

/// `ciStatusPayload`.
pub fn ci_status_payload(target: &CiTarget, signal: &CiSignal) -> Value {
    json!({
        "repositoryId": target.repository_id,
        "repositoryName": target.repository_name,
        "slug": target.slug,
        "branch": target.branch,
        "sha": signal.sha,
        "status": signal.status,
        "runs": signal.runs,
    })
}

/* ── The default branch ────────────────────────────────────────────────── */

/// What a start answered (`OpenedWork`).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenedWork {
    pub task_id: Option<String>,
    pub workstream_id: Option<String>,
    /// `started`, `approval`, `already_running` or `refused`.
    pub state: String,
    pub message: String,
}

impl OpenedWork {
    fn refused(message: &str) -> OpenedWork {
        OpenedWork { task_id: None, workstream_id: None, state: "refused".into(), message: message.into() }
    }

    /// An `OpenedWork` a handler answered, when the value is one.
    fn from_value(value: &Value) -> Option<OpenedWork> {
        let object = value.as_object()?;
        if !object.contains_key("state") || !object.contains_key("taskId") {
            return None;
        }
        let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_string);
        Some(OpenedWork { task_id: text("taskId"), workstream_id: text("workstreamId"), state: text("state").unwrap_or_default(), message: text("message").unwrap_or_default() })
    }
}

/// A fix to open.
#[derive(Debug, Clone, PartialEq)]
pub struct FixWork {
    pub project_id: String,
    pub repo_id: String,
    pub title: String,
    pub objective: String,
    pub node_id: Option<String>,
}

/// A ticket for a person. It does not start an engineer.
#[derive(Debug, Clone, PartialEq)]
pub struct PersonWork {
    pub project_id: String,
    pub title: String,
    pub objective: String,
}

/// A fix or a person's ticket to close.
#[derive(Debug, Clone, PartialEq)]
pub struct CloseWork {
    pub task_id: String,
    pub workstream_id: Option<String>,
    /// `done` or `cancelled`.
    pub task_status: &'static str,
    pub reason: String,
}

/// Where the responder reads and acts; [`Live`] in the server, a fake in tests.
pub trait CiPorts: Sync {
    fn read<'a>(&'a self, target: &'a CiTarget) -> BoxFuture<'a, Option<CiSignal>>;
    fn logs<'a>(&'a self, repository_id: &'a str, runs: Vec<Value>) -> BoxFuture<'a, Vec<Value>>;
    fn workstream<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<WorkstreamSnap>>>;
    fn culprit<'a>(&'a self, target: &'a CiTarget, sha: &'a str) -> BoxFuture<'a, Option<MergeCulprit>>;
    fn open<'a>(&'a self, work: FixWork) -> BoxFuture<'a, Result<OpenedWork>>;
    fn record<'a>(&'a self, work: PersonWork) -> BoxFuture<'a, Result<Option<String>>>;
    fn close<'a>(&'a self, work: CloseWork) -> BoxFuture<'a, Result<()>>;
    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>>;
    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>>;
    fn log(&self, message: &str);
}

/// One lock per key, so readings of one repository are applied in turn (`serial`).
fn serial(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static TAILS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    TAILS.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner()).entry(key.to_string()).or_default().clone()
}

/// `CiResponder.receive`: one repository's reading, from a webhook or a delivered status.
pub async fn receive(ports: &dyn CiPorts, target: &CiTarget, webhook: Option<CiSignal>) -> Result<()> {
    let lock = serial(&target.key);
    let _turn = lock.lock().await;
    let stored = parse_watch(&ports.get(WATCHES, &target.key).await?);
    let workstream = match stored.flight.as_ref().and_then(|flight| flight.workstream_id.as_deref()) {
        Some(id) => ports.workstream(id).await?,
        None => None,
    };
    let watch = with_ended_flight(stored, workstream.as_ref());
    let read = ports.read(target).await;
    let signal = combine_signals(webhook, read);
    let action = decide(signal.as_ref(), &watch);
    let next = apply(ports, target, signal.as_ref(), watch, action).await?;
    ports.put(WATCHES, &target.key, serde_json::to_value(&next)?).await
}

async fn apply(ports: &dyn CiPorts, target: &CiTarget, signal: Option<&CiSignal>, watch: WatchState, action: CiAction) -> Result<WatchState> {
    let name = &target.repository_name;
    if action == CiAction::Close {
        let reason = format!("The default branch {} is green again.", target.branch);
        if let Some(flight) = &watch.flight {
            ports.close(CloseWork { task_id: flight.task_id.clone(), workstream_id: flight.workstream_id.clone(), task_status: "done", reason: reason.clone() }).await?;
        }
        if let Some(task_id) = &watch.escalation_task_id {
            ports.close(CloseWork { task_id: task_id.clone(), workstream_id: None, task_status: "done", reason }).await?;
        }
        ports.log(&format!("{name}: {} is green; the fix was closed", target.branch));
        return Ok(WatchState::default());
    }
    let Some(signal) = signal.filter(|signal| signal.status == "failed" && matches!(action, CiAction::Dispatch | CiAction::Escalate)) else {
        if action == CiAction::Report {
            ports.log(&format!("{name}: the default branch is red with no commit; no engineer was started"));
        }
        return Ok(watch);
    };
    let culprit = ports.culprit(target, &signal.sha).await;
    let unattributed = action == CiAction::Dispatch && culprit.is_none() && target.attribution == CiAttribution::Merge;
    let runs = ports.logs(&target.repository_id, signal.runs.clone()).await;
    let (title, objective) = fix_brief(&BriefInput {
        repository: name,
        branch: &target.branch,
        sha: &signal.sha,
        runs: &runs,
        escalated: action == CiAction::Escalate,
        culprit: culprit.as_ref(),
        unattributed,
    });
    let head: String = signal.sha.chars().take(12).collect();
    if unattributed || action == CiAction::Escalate {
        let recorded = ports.record(PersonWork { project_id: target.project_id.clone(), title, objective }).await?;
        ports.log(&if unattributed {
            format!("{name}: {} is red at {head} and no merge explains it; reported", target.branch)
        } else {
            format!("{name}: {} is still red; a person needs to take it", target.branch)
        });
        return Ok(WatchState { escalation_task_id: recorded.or(watch.escalation_task_id.clone()), ..watch });
    }
    let opened = ports
        .open(FixWork { project_id: target.project_id.clone(), repo_id: target.repository_id.clone(), title, objective, node_id: target.node_id.clone() })
        .await?;
    let Some(task_id) = opened.task_id.clone().filter(|_| opened.state != "refused") else {
        if let Some(task_id) = opened.task_id.clone() {
            let reason = if opened.message.is_empty() { "The engineer could not be started.".to_string() } else { opened.message.clone() };
            ports.close(CloseWork { task_id, workstream_id: opened.workstream_id.clone(), task_status: "cancelled", reason }).await?;
        }
        ports.log(&format!("{name}: the fix was not started: {}", if opened.message.is_empty() { "no reason given" } else { &opened.message }));
        return Ok(watch);
    };
    ports.log(&format!("{name}: {} is red at {head}; a fix {}", target.branch, opened.state));
    Ok(WatchState {
        attempts: watch.attempts + 1,
        escalation_task_id: None,
        flight: Some(Flight { task_id, workstream_id: opened.workstream_id, sha: signal.sha.clone(), phase: "open".into() }),
    })
}

/// `pollLinkedDefaultBranches`: publish each watched head whose reading changed since the last poll. Answers how many.
pub async fn poll_linked_default_branches<F, Fut>(ports: &dyn CiPorts, targets: &[CiTarget], publish: F) -> Result<usize>
where
    F: Fn(CiTarget, CiSignal) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let mut published = 0;
    for target in targets {
        let Some(signal) = ports.read(target).await else { continue };
        let previous = ports.get(READINGS, &target.key).await?;
        if previous.get("status").and_then(Value::as_str) == Some(signal.status.as_str()) && previous.get("sha").and_then(Value::as_str) == Some(signal.sha.as_str()) {
            continue;
        }
        ports.put(READINGS, &target.key, json!({ "status": signal.status, "sha": signal.sha })).await?;
        publish(target.clone(), signal).await?;
        published += 1;
    }
    Ok(published)
}

/* ── A ticket's branch ─────────────────────────────────────────────────── */

/// A workstream whose branch CI went red, in a project whose workflow links `ci.failed` out of its Engineering node.
#[derive(Debug, Clone, PartialEq)]
pub struct BranchFailure {
    pub project_id: String,
    pub workstream_id: String,
    pub repository_id: String,
    pub branch: String,
    pub title: String,
    /// The Engineering node it is published from.
    pub node_id: String,
    /// How many times it is sent on (the node's `ci-attempts`).
    pub attempts: u32,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchWatch {
    /// The failing commit last sent back or escalated.
    pub sha: Option<String>,
    pub attempts: u32,
    pub escalation_task_id: Option<String>,
}

pub fn parse_branch_watch(value: &Value) -> BranchWatch {
    BranchWatch {
        sha: value.get("sha").and_then(Value::as_str).filter(|sha| !sha.is_empty()).map(str::to_string),
        attempts: value.get("attempts").and_then(Value::as_f64).filter(|n| *n > 0.0).map_or(0, |n| n as u32),
        escalation_task_id: value.get("escalationTaskId").and_then(Value::as_str).map(str::to_string),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BranchAction {
    Send,
    Dedupe,
    Escalate,
    Ignore,
}

/// `decideBranch`: one failing commit goes back to the engineer once; after `max` sends the next new failure goes to a person, once.
pub fn decide_branch(signal: Option<&CiSignal>, watch: &BranchWatch, max: u32) -> BranchAction {
    let Some(signal) = signal.filter(|signal| signal.status == "failed") else { return BranchAction::Ignore };
    if signal.sha.trim().is_empty() || watch.sha.as_deref() == Some(signal.sha.as_str()) {
        return BranchAction::Dedupe;
    }
    if watch.attempts >= max.max(1) {
        return if watch.escalation_task_id.is_some() { BranchAction::Dedupe } else { BranchAction::Escalate };
    }
    BranchAction::Send
}

/// Where a ticket branch's failure is read and sent; [`Live`] in the server, a fake in tests.
pub trait BranchPorts: Sync {
    fn read_branch<'a>(&'a self, failure: &'a BranchFailure) -> BoxFuture<'a, Option<CiSignal>>;
    fn branch_logs<'a>(&'a self, repository_id: &'a str, runs: Vec<Value>) -> BoxFuture<'a, Vec<Value>>;
    /// Publish `ci.failed` from the Engineering node. True when an engineer took it.
    fn send<'a>(&'a self, failure: &'a BranchFailure, payload: Value) -> BoxFuture<'a, Result<bool>>;
    fn record_person<'a>(&'a self, work: PersonWork) -> BoxFuture<'a, Result<Option<String>>>;
    fn branch_get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Value>>;
    fn branch_put<'a>(&'a self, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>>;
    fn branch_log(&self, message: &str);
}

/// `respondToBranchFailure`: send a red ticket branch back to its engineer, dedupe it, or hand it to a person.
pub async fn respond_to_branch_failure(ports: &dyn BranchPorts, failure: &BranchFailure) -> Result<BranchAction> {
    let lock = serial(&format!("branch:{}", failure.workstream_id));
    let _turn = lock.lock().await;
    let watch = parse_branch_watch(&ports.branch_get(&failure.workstream_id).await?);
    let signal = ports.read_branch(failure).await;
    let action = decide_branch(signal.as_ref(), &watch, failure.attempts);
    let Some(signal) = signal.filter(|_| matches!(action, BranchAction::Send | BranchAction::Escalate)) else { return Ok(action) };
    let runs = ports.branch_logs(&failure.repository_id, signal.runs.clone()).await;
    if action == BranchAction::Escalate {
        let (title, objective) = branch_escalation_brief(&failure.title, &failure.branch, &signal.sha, &failure.workstream_id, watch.attempts, &runs);
        let recorded = ports.record_person(PersonWork { project_id: failure.project_id.clone(), title, objective }).await?;
        ports.branch_log(&format!("{}: still red after {} retries; a person needs to take it", failure.branch, watch.attempts));
        let next = BranchWatch { sha: Some(signal.sha.clone()), escalation_task_id: recorded, ..watch };
        ports.branch_put(&failure.workstream_id, serde_json::to_value(&next)?).await?;
        return Ok(action);
    }
    let attempt = watch.attempts + 1;
    let payload = json!({
        "projectId": failure.project_id,
        "workstreamId": failure.workstream_id,
        "repositoryId": failure.repository_id,
        "branch": failure.branch,
        "sha": signal.sha,
        "runs": runs,
        "attempt": attempt,
        "attempts": failure.attempts,
    });
    if !ports.send(failure, payload).await? {
        ports.branch_log(&format!("{}: CI is red and nothing along ci.failed took it", failure.branch));
        return Ok(BranchAction::Ignore);
    }
    let head: String = signal.sha.chars().take(12).collect();
    ports.branch_log(&format!("{}: CI is red at {head}; sent back to its engineer ({attempt}/{})", failure.branch, failure.attempts));
    let next = BranchWatch { sha: Some(signal.sha.clone()), attempts: attempt, ..watch };
    ports.branch_put(&failure.workstream_id, serde_json::to_value(&next)?).await?;
    Ok(action)
}

/// `ciFailedSource`: the Engineering node a link carries `ci.failed` out of; none when no link does.
pub fn ci_failed_source(workflow: &ProjectWorkflow) -> Option<&ProjectWorkflowNode> {
    engineering_source(workflow, CI_FAILED_EVENT)
}

/// The Engineering node a link carries `event` out of; none when no link does.
pub fn engineering_source<'a>(workflow: &'a ProjectWorkflow, event: &str) -> Option<&'a ProjectWorkflowNode> {
    let engineering = engineering_agent();
    workflow.nodes.iter().filter(|node| node_agent_ref(node) == Some(engineering)).find(|node| {
        workflow.links.iter().any(|link| link.from == node.id && link_trigger(link.trigger.as_deref(), link.label.as_deref()).as_deref() == Some(event))
    })
}

/// The `ci.status_changed` a pull request's CI sends a review: the package is
/// the workstream that opened it (as `pr.opened` names it), scoped to the
/// pull request, green or red.
pub fn pull_request_ci_payload(workstream_id: &str, task_id: Option<&str>, number: Option<i64>, remote_url: Option<&str>, branch: Option<&str>, passed: bool) -> Value {
    json!({
        "id": workstream_id,
        "workstreamId": workstream_id,
        "taskId": task_id,
        "status": if passed { "green" } else { "red" },
        "scope": "pull_request",
        "number": number,
        "remoteUrl": remote_url,
        "head": branch,
    })
}

/// A workstream's pull request CI newly read green or red: `ci.status_changed`
/// from its project's Engineering node, naming the workstream, when a link
/// carries that event out of Engineering (to a Review node, so an approval
/// waiting on CI can finish). Publishing needs no CI plugin; with no link
/// nothing is sent.
pub async fn on_pull_request_ci(reach: &Reach<'_>, workstream_id: &str, passed: bool) -> Result<()> {
    let row = sqlx::query(
        "select w.project_id, w.project_task_id, w.pr_number::bigint as pr_number, w.pr_url, w.branch, w.archived, r.remote_url, p.configuration
           from workstreams w join projects p on p.id = w.project_id left join repos r on r.id = w.repo_id where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(reach.db)
    .await?;
    let Some(row) = row else { return Ok(()) };
    let archived = row.try_get::<Option<bool>, _>("archived").ok().flatten() == Some(true);
    if archived || row_text(&row, "pr_url").is_none_or(|url| url.is_empty()) {
        return Ok(());
    }
    let configuration: Option<Value> = row.try_get("configuration").ok().flatten();
    let view = project_workflow(&configuration.unwrap_or(Value::Null));
    let Some(node) = engineering_source(&view.workflow, CI_STATUS_EVENT) else { return Ok(()) };
    let number = row.try_get::<Option<i64>, _>("pr_number").ok().flatten();
    let payload = pull_request_ci_payload(
        workstream_id,
        row_text(&row, "project_task_id").as_deref(),
        number,
        row_text(&row, "remote_url").as_deref(),
        row_text(&row, "branch").as_deref(),
        passed,
    );
    let event = WorkflowEvent { project_id: row_text(&row, "project_id").unwrap_or_default(), kind: CI_STATUS_EVENT.into(), source_node_id: Some(node.id.clone()), payload };
    deliver_workflow_event(reach, None, &event).await.map(drop)
}

/* ── The server's side ─────────────────────────────────────────────────── */

/// The production ports: the database, the forges through the plugin host, the board's commands.
pub struct Live<'a> {
    pub reach: &'a Reach<'a>,
    /// The status arrived at Engineering, which opens the fix itself. A CI fix node saved before that hands it on along `ticket.ready`.
    pub direct: bool,
}

fn row_text(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

impl Live<'_> {
    async fn command(&self, kind: &str, payload: Value) -> Result<Value> {
        crate::domain::board_start::execute_command(self.reach, kind, payload, CI_RESPONDER_ACTOR).await
    }

    /// `ciSource`: the forge that reads the repository's CI, the target and the default branch.
    async fn ci_source(&self, repository_id: &str) -> Result<Option<(String, String, String)>> {
        let row = sqlx::query("select remote_url, default_branch, ci_provider, ci_target from repos where id = $1").bind(repository_id).fetch_optional(self.reach.db).await?;
        let Some(row) = row else { return Ok(None) };
        let remote = row_text(&row, "remote_url");
        let provider = self.reach.host.provider_for_remote(remote.as_deref(), row_text(&row, "ci_provider").as_deref());
        let Some(forge) = provider.ci().cloned() else { return Ok(None) };
        let slug = parse_repo_slug(remote.as_deref());
        let assigned = row_text(&row, "ci_target").map(|target| target.trim().to_string()).filter(|target| !target.is_empty());
        let target = match assigned {
            Some(target) => Some(target),
            None if forge.ci_default_target => match self.reach.host.forge_call(&forge.id, "ci.defaultTarget", json!([slug.clone().unwrap_or_default()])).await {
                Ok(Value::String(target)) if !target.is_empty() => Some(target),
                _ => slug,
            },
            None => slug,
        };
        let branch = row_text(&row, "default_branch").filter(|branch| !branch.is_empty()).unwrap_or_else(|| "main".into());
        Ok(target.filter(|target| !target.is_empty()).map(|target| (forge.id, target, branch)))
    }

    /// `readBranch`: a branch's head (the default branch when `branch` is none); none when CI cannot be read.
    async fn read_head(&self, repository_id: &str, branch: Option<&str>) -> Option<CiSignal> {
        let (forge, target, default_branch) = self.ci_source(repository_id).await.ok()??;
        let branch = branch.filter(|branch| !branch.is_empty()).unwrap_or(&default_branch);
        let scope = self.reach.host.forge_call(&forge, "ci.head", json!([target, branch])).await.ok()?;
        signal_from_scope(&scope)
    }

    /// `attachFailingLogs`: the first three runs with their failed jobs' logs.
    async fn attach_logs(&self, repository_id: &str, runs: Vec<Value>) -> Vec<Value> {
        let Ok(Some((forge, target, _))) = self.ci_source(repository_id).await else { return runs };
        let mut enriched = Vec::with_capacity(runs.len());
        for (index, mut run) in runs.into_iter().enumerate() {
            if index < 3 {
                if let Some(log) = run.get("log").and_then(Value::as_str).filter(|log| !log.is_empty()) {
                    run["log"] = json!(redact_secrets(log));
                } else if let Ok(detail) = self.reach.host.forge_call(&forge, "ci.run", json!([target, js_string(run.get("id"))])).await {
                    run["log"] = logs_from_detail(&detail).map_or(Value::Null, Value::String);
                }
            }
            enriched.push(run);
        }
        enriched
    }

    async fn record_ticket(&self, work: PersonWork) -> Result<Option<String>> {
        let created = self.command("projectTask.create", json!({ "projectId": work.project_id, "title": work.title, "objective": work.objective, "status": "planned" })).await?;
        Ok((created["ok"] == json!(true)).then(|| created["result"]["taskId"].as_str().map(str::to_string)).flatten().filter(|id| !id.is_empty()))
    }

    fn storage(&self) -> NativeStorage<'_> {
        NativeStorage { db: self.reach.db, plugin_id: CI_PLUGIN_ID }
    }

    async fn storage_get(&self, collection: &str, key: &str) -> Result<Value> {
        self.storage().get(collection, key).await
    }

    async fn storage_put(&self, collection: &str, key: &str, value: Value) -> Result<()> {
        self.storage().put(collection, key, value).await
    }

    fn say(&self, message: &str) {
        super::native::plugin_log(CI_PLUGIN_ID, message);
    }
}

impl CiPorts for Live<'_> {
    fn read<'a>(&'a self, target: &'a CiTarget) -> BoxFuture<'a, Option<CiSignal>> {
        self.read_head(&target.repository_id, None).boxed()
    }

    fn logs<'a>(&'a self, repository_id: &'a str, runs: Vec<Value>) -> BoxFuture<'a, Vec<Value>> {
        self.attach_logs(repository_id, runs).boxed()
    }

    fn workstream<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<WorkstreamSnap>>> {
        async move {
            let row = sqlx::query("select status, archived from workstreams where id = $1").bind(workstream_id).fetch_optional(self.reach.db).await?;
            Ok(row.map(|row| WorkstreamSnap { status: row_text(&row, "status").unwrap_or_default(), archived: row.try_get::<Option<bool>, _>("archived").ok().flatten() == Some(true) }))
        }
        .boxed()
    }

    fn culprit<'a>(&'a self, target: &'a CiTarget, sha: &'a str) -> BoxFuture<'a, Option<MergeCulprit>> {
        async move { find_merge_culprit(self.reach.db, &target.repository_id, sha).await.ok().flatten() }.boxed()
    }

    fn open<'a>(&'a self, work: FixWork) -> BoxFuture<'a, Result<OpenedWork>> {
        async move {
            if self.direct {
                if self.reach.hub.is_none() {
                    return Ok(OpenedWork::refused("Engineering dispatch is not available."));
                }
                let opened = open_engineering(self.reach, &work.project_id, &work.repo_id, &work.title, &work.objective).await?;
                return Ok(OpenedWork::from_value(&opened).unwrap_or_else(|| OpenedWork::refused("The engineer could not be started.")));
            }
            engineer_through_workflow(self.reach, &work).await
        }
        .boxed()
    }

    fn record<'a>(&'a self, work: PersonWork) -> BoxFuture<'a, Result<Option<String>>> {
        self.record_ticket(work).boxed()
    }

    fn close<'a>(&'a self, work: CloseWork) -> BoxFuture<'a, Result<()>> {
        async move {
            let reason: String = work.reason.chars().take(500).collect();
            if let Some(workstream_id) = &work.workstream_id {
                sqlx::query("update approvals set status = 'denied', note = $2, resolved_at = now(), resolved_by = $3 where workstream_id = $1 and status = 'pending'")
                    .bind(workstream_id)
                    .bind(&reason)
                    .bind(CI_RESPONDER_ACTOR)
                    .execute(self.reach.db)
                    .await?;
                let runs: Vec<String> = sqlx::query_scalar(&format!("select id from runs where workstream_id = $1 and status in {ACTIVE_RUN}")).bind(workstream_id).fetch_all(self.reach.db).await?;
                for run_id in runs {
                    self.command("run.cancel", json!({ "runId": run_id })).await?;
                }
                if let Some(ws) = CiPorts::workstream(self, workstream_id).await? {
                    if !ws.archived && ws.status != "done" {
                        self.command("workstream.archive", json!({ "workstreamId": workstream_id })).await?;
                    }
                }
            }
            self.command("projectTask.update", json!({ "taskId": work.task_id, "status": work.task_status })).await.map(drop)
        }
        .boxed()
    }

    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>> {
        self.storage_get(collection, key).boxed()
    }

    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
        self.storage_put(collection, key, value).boxed()
    }

    fn log(&self, message: &str) {
        self.say(message);
    }
}

impl BranchPorts for Live<'_> {
    fn read_branch<'a>(&'a self, failure: &'a BranchFailure) -> BoxFuture<'a, Option<CiSignal>> {
        self.read_head(&failure.repository_id, Some(&failure.branch)).boxed()
    }

    fn branch_logs<'a>(&'a self, repository_id: &'a str, runs: Vec<Value>) -> BoxFuture<'a, Vec<Value>> {
        self.attach_logs(repository_id, runs).boxed()
    }

    fn send<'a>(&'a self, failure: &'a BranchFailure, payload: Value) -> BoxFuture<'a, Result<bool>> {
        async move {
            let event = WorkflowEvent { project_id: failure.project_id.clone(), kind: CI_FAILED_EVENT.into(), source_node_id: Some(failure.node_id.clone()), payload };
            let delivered = deliver_workflow_event(self.reach, None, &event).await?;
            Ok(delivered.results.iter().any(|result| result.get("sent") == Some(&Value::Bool(true))))
        }
        .boxed()
    }

    fn record_person<'a>(&'a self, work: PersonWork) -> BoxFuture<'a, Result<Option<String>>> {
        self.record_ticket(work).boxed()
    }

    fn branch_get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Value>> {
        self.storage_get(BRANCHES, key).boxed()
    }

    fn branch_put<'a>(&'a self, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
        self.storage_put(BRANCHES, key, value).boxed()
    }

    fn branch_log(&self, message: &str) {
        self.say(message);
    }
}

/// `engineerThroughWorkflow`: ask the project's workflow to start an engineer along `ticket.ready`.
async fn engineer_through_workflow(reach: &Reach<'_>, work: &FixWork) -> Result<OpenedWork> {
    let payload = json!({ "start": "immediate", "projectId": work.project_id, "repositoryId": work.repo_id, "title": work.title, "objective": work.objective });
    let event = WorkflowEvent { project_id: work.project_id.clone(), kind: "ticket.ready".into(), source_node_id: work.node_id.clone(), payload };
    let delivered = deliver_workflow_event(reach, None, &event).await?;
    if let Some(opened) = delivered.results.iter().find_map(OpenedWork::from_value) {
        return Ok(opened);
    }
    Ok(OpenedWork::refused(if delivered.deliveries.is_empty() {
        "No link carries ticket.ready from the CI fix node to an engineer."
    } else {
        "No engineer accepted the ticket."
    }))
}

/// `findMergeCulprit`: the workstream whose last observed change request has `sha` as its merge commit.
pub async fn find_merge_culprit(db: &sqlx::PgPool, repository_id: &str, sha: &str) -> Result<Option<MergeCulprit>> {
    let wanted = sha.trim().to_lowercase();
    if wanted.is_empty() {
        return Ok(None);
    }
    let row = sqlx::query(
        "select id, project_task_id, title, pr_url, pr_number::bigint as pr_number from workstreams
          where repo_id = $1 and lower(coalesce(pr_status->>'mergeCommitSha', '')) = $2
          order by updated_at desc limit 1",
    )
    .bind(repository_id)
    .bind(&wanted)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| MergeCulprit {
        workstream_id: row_text(&row, "id").unwrap_or_default(),
        task_id: row_text(&row, "project_task_id").filter(|id| !id.is_empty()),
        title: row_text(&row, "title").unwrap_or_default(),
        pr_url: row_text(&row, "pr_url").filter(|url| !url.is_empty()),
        pr_number: row.try_get::<Option<i64>, _>("pr_number").ok().flatten(),
    }))
}

/// `watchedRepositories`: each repository of a project whose saved workflow lists Main branch CI (or, before it, CI fix).
pub async fn watched_repositories(db: &sqlx::PgPool) -> Result<Vec<CiTarget>> {
    let projects = sqlx::query("select id, name, configuration from projects").fetch_all(db).await?;
    let mut targets = Vec::new();
    for project in projects {
        let configuration: Option<Value> = project.try_get("configuration").ok().flatten();
        let Some((node_id, trigger)) = main_ci_node(&configuration.unwrap_or(Value::Null)) else { continue };
        let project_id = row_text(&project, "id").unwrap_or_default();
        let project_name = row_text(&project, "name").unwrap_or_default();
        let repos = sqlx::query("select id, name, remote_url, default_branch from repos where project_id = $1 order by sort_order asc, created_at asc")
            .bind(&project_id)
            .fetch_all(db)
            .await?;
        for repo in repos {
            let repository_id = row_text(&repo, "id").unwrap_or_default();
            let name = [row_text(&repo, "name"), Some(project_name.clone())].into_iter().flatten().find(|name| !name.is_empty()).unwrap_or_else(|| repository_id.clone());
            targets.push(CiTarget {
                key: format!("{project_id}:{repository_id}"),
                project_id: project_id.clone(),
                repository_id,
                repository_name: name,
                slug: parse_repo_slug(row_text(&repo, "remote_url").as_deref()),
                branch: row_text(&repo, "default_branch").filter(|branch| !branch.is_empty()).unwrap_or_else(|| "main".into()),
                node_id: Some(node_id.clone()),
                source_node_id: trigger.then(|| node_id.clone()),
                attribution: CiAttribution::Merge,
            });
        }
    }
    Ok(targets)
}

/// `publishCiStatus`: `ci.status_changed` for one watched repository, from its Main branch CI trigger.
pub async fn publish_ci_status(reach: &Reach<'_>, target: &CiTarget, signal: &CiSignal) -> Result<()> {
    let event = WorkflowEvent {
        project_id: target.project_id.clone(),
        kind: CI_STATUS_EVENT.into(),
        source_node_id: target.source_node_id.clone(),
        payload: ci_status_payload(target, signal),
    };
    deliver_workflow_event(reach, None, &event).await.map(drop)
}

/// `onCiStatus`: one delivered `ci.status_changed`: decide, then open (or hand on) one fix.
async fn on_ci_status(reach: &Reach<'_>, call: &WorkflowCall<'_>) -> Result<()> {
    let payload = call.payload;
    let Some(repository_id) = payload.get("repositoryId").and_then(Value::as_str).filter(|id| !id.is_empty()) else { return Ok(()) };
    let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_string);
    let delivery = call.delivery;
    let target = CiTarget {
        key: format!("{}:{repository_id}", call.project_id),
        project_id: call.project_id.to_string(),
        repository_id: repository_id.to_string(),
        repository_name: text("repositoryName").unwrap_or_else(|| repository_id.to_string()),
        slug: text("slug"),
        branch: text("branch").unwrap_or_else(|| "main".into()),
        node_id: delivery.pointer("/to/id").and_then(Value::as_str).map(str::to_string),
        source_node_id: None,
        attribution: attribution_from(&[delivery.pointer("/from/config"), delivery.get("config")]),
    };
    let direct = delivery.get("agent").and_then(Value::as_str) == Some(engineering_agent());
    receive(&Live { reach, direct }, &target, signal_from_status_payload(payload)).await
}

/// A checked hook's notice, published for each watched repository it names (`publishHook`).
pub async fn publish_hook(reach: &Reach<'_>, notice: HookNotice) -> Result<()> {
    let (slug, branch) = match &notice {
        HookNotice::Ignore => return Ok(()),
        HookNotice::Failure { slug, branch, .. } | HookNotice::Recheck { slug, branch, .. } => (slug.clone(), branch.clone()),
    };
    let targets = watched_repositories(reach.db).await?;
    let live = Live { reach, direct: false };
    for target in targets_for_notice(&targets, &slug, &branch) {
        match &notice {
            HookNotice::Failure { sha, run, .. } => publish_ci_status(reach, target, &CiSignal { status: "failed".into(), sha: sha.clone(), runs: vec![run.clone()] }).await?,
            _ => {
                if let Some(read) = CiPorts::read(&live, target).await {
                    publish_ci_status(reach, target, &read).await?;
                }
            }
        }
    }
    Ok(())
}

/// `branchFailureFor`: the failure to act on for a workstream whose CI read red, or none when nothing would take it.
pub async fn branch_failure_for(db: &sqlx::PgPool, workstream_id: &str) -> Result<Option<BranchFailure>> {
    let row = sqlx::query(
        "select w.id, w.project_id, w.repo_id, w.branch, w.title, w.status, w.archived, p.configuration
           from workstreams w join projects p on p.id = w.project_id where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let (repo_id, branch) = (row_text(&row, "repo_id").filter(|id| !id.is_empty()), row_text(&row, "branch").filter(|branch| !branch.is_empty()));
    let status = row_text(&row, "status").unwrap_or_default();
    let archived = row.try_get::<Option<bool>, _>("archived").ok().flatten() == Some(true);
    let (Some(repository_id), Some(branch)) = (repo_id, branch) else { return Ok(None) };
    if archived || !HANDED_ON.contains(&status.as_str()) {
        return Ok(None);
    }
    let configuration: Option<Value> = row.try_get("configuration").ok().flatten();
    let view = project_workflow(&configuration.unwrap_or(Value::Null));
    if view.source != ProjectWorkflowSource::Saved {
        return Ok(None);
    }
    let Some(node) = ci_failed_source(&view.workflow) else { return Ok(None) };
    let options = builtin_node_containers().iter().find(|container| container.id == engineering_agent()).map(|container| container.options.as_slice()).unwrap_or_default();
    let attempts = node_config(node, options).get(CI_ATTEMPTS_OPTION).and_then(Value::as_f64).filter(|n| *n > 0.0).map_or(BRANCH_ATTEMPTS as u32, |n| n.floor() as u32);
    Ok(Some(BranchFailure {
        project_id: row_text(&row, "project_id").unwrap_or_default(),
        workstream_id: row_text(&row, "id").unwrap_or_default(),
        title: row_text(&row, "title").unwrap_or_else(|| branch.clone()),
        repository_id,
        branch,
        node_id: node.id.clone(),
        attempts,
    }))
}

/// A workstream's branch CI newly read as failed (`setBranchCiFailedListener`): act on it while the plugin is enabled.
pub async fn on_branch_ci_failed(reach: &Reach<'_>, workstream_id: &str) -> Result<()> {
    if !plugin_enabled(reach.db, CI_PLUGIN_ID).await? {
        return Ok(());
    }
    if let Some(failure) = branch_failure_for(reach.db, workstream_id).await? {
        respond_to_branch_failure(&Live { reach, direct: false }, &failure).await?;
    }
    Ok(())
}

/// The backup poll: every `CI_RESPONDER_POLL_MS` (15 minutes by default; `0` is off), while the plugin is enabled.
pub fn poll_loop(host: Arc<PluginHost>) {
    let interval = ci_poll_interval_ms(std::env::var("CI_RESPONDER_POLL_MS").ok().as_deref());
    if interval == 0 {
        return;
    }
    crate::profile_scope::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(interval));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if let Err(error) = poll(&host.reach()).await {
                println!("[plugin {CI_PLUGIN_ID}] {error:#}");
            }
        }
    });
}

async fn poll(reach: &Reach<'_>) -> Result<()> {
    if !plugin_enabled(reach.db, CI_PLUGIN_ID).await? {
        return Ok(());
    }
    let targets = watched_repositories(reach.db).await?;
    poll_linked_default_branches(&Live { reach, direct: false }, &targets, |target, signal| async move { publish_ci_status(reach, &target, &signal).await }).await.map(drop)
}

pub struct CiResponderPlugin;

impl NativePlugin for CiResponderPlugin {
    fn id(&self) -> &'static str {
        CI_PLUGIN_ID
    }

    /// Main branch CI → Engineering is the flow; CI fix is a node saved before it.
    fn workflow(&self) -> Vec<NativeBinding> {
        vec![
            NativeBinding { agent: engineering_agent().to_string(), event: CI_STATUS_EVENT },
            NativeBinding { agent: CI_AGENT.to_string(), event: CI_STATUS_EVENT },
        ]
    }

    fn workflow_event<'a>(&'a self, reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        async move {
            on_ci_status(reach, &call).await?;
            Ok(Value::Null)
        }
        .boxed()
    }
}

fn truthy(value: Option<&Value>) -> bool {
    autopilot_contracts::js::truthy(value)
}

/// `String(value)`.
fn js_string(value: Option<&Value>) -> String {
    autopilot_contracts::js::to_string(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "test-hook-secret";

    fn run(id: &str, log: Option<&str>) -> Value {
        json!({ "id": id, "name": "CI", "conclusion": "failure", "url": format!("https://ci.example/runs/{id}"), "log": log })
    }

    fn failed(sha: &str, id: &str) -> CiSignal {
        CiSignal { status: "failed".into(), sha: sha.into(), runs: vec![run(id, None)] }
    }

    fn passed(sha: &str) -> CiSignal {
        CiSignal { status: "passed".into(), sha: sha.into(), runs: vec![] }
    }

    fn target() -> CiTarget {
        CiTarget {
            key: "proj_1:repo_1".into(),
            project_id: "proj_1".into(),
            repository_id: "repo_1".into(),
            repository_name: "app".into(),
            slug: Some("acme/app".into()),
            branch: "main".into(),
            ..CiTarget::default()
        }
    }

    fn culprit() -> MergeCulprit {
        MergeCulprit {
            workstream_id: "ws_merged".into(),
            task_id: Some("task_merged".into()),
            title: "Add billing export".into(),
            pr_url: Some("https://github.com/acme/app/pull/42".into()),
            pr_number: Some(42),
        }
    }

    #[derive(Default)]
    struct State {
        read: Option<CiSignal>,
        workstream: Option<WorkstreamSnap>,
        culprit: Option<MergeCulprit>,
        open: Option<OpenedWork>,
        opened: Vec<FixWork>,
        closed: Vec<CloseWork>,
        recorded: Vec<PersonWork>,
        logs: Vec<String>,
        rows: HashMap<String, Value>,
        reads: usize,
    }

    /// The default-branch responder's world, in memory.
    struct Fake(Mutex<State>);

    impl Fake {
        fn new(read: Option<CiSignal>) -> Fake {
            Fake(Mutex::new(State {
                read,
                culprit: Some(culprit()),
                open: Some(OpenedWork { task_id: Some("task_1".into()), workstream_id: Some("ws_1".into()), state: "started".into(), message: "started".into() }),
                ..State::default()
            }))
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap()
        }

        /// `CiResponder.tick`: read the target and decide.
        async fn tick(&self, target: &CiTarget) {
            receive(self, target, None).await.unwrap();
        }
    }

    fn ready<'a, T: Send + 'a>(value: T) -> BoxFuture<'a, T> {
        async move { value }.boxed()
    }

    impl CiPorts for Fake {
        fn read<'a>(&'a self, _target: &'a CiTarget) -> BoxFuture<'a, Option<CiSignal>> {
            let mut state = self.state();
            state.reads += 1;
            ready(state.read.clone())
        }
        fn logs<'a>(&'a self, _repository_id: &'a str, runs: Vec<Value>) -> BoxFuture<'a, Vec<Value>> {
            ready(runs)
        }
        fn workstream<'a>(&'a self, _workstream_id: &'a str) -> BoxFuture<'a, Result<Option<WorkstreamSnap>>> {
            ready(Ok(self.state().workstream.clone()))
        }
        fn culprit<'a>(&'a self, _target: &'a CiTarget, _sha: &'a str) -> BoxFuture<'a, Option<MergeCulprit>> {
            ready(self.state().culprit.clone())
        }
        fn open<'a>(&'a self, work: FixWork) -> BoxFuture<'a, Result<OpenedWork>> {
            let mut state = self.state();
            state.opened.push(work);
            ready(Ok(state.open.clone().unwrap()))
        }
        fn record<'a>(&'a self, work: PersonWork) -> BoxFuture<'a, Result<Option<String>>> {
            self.state().recorded.push(work);
            ready(Ok(Some("task_needs_you".into())))
        }
        fn close<'a>(&'a self, work: CloseWork) -> BoxFuture<'a, Result<()>> {
            self.state().closed.push(work);
            ready(Ok(()))
        }
        fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>> {
            ready(Ok(self.state().rows.get(&format!("{collection}:{key}")).cloned().unwrap_or(Value::Null)))
        }
        fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
            self.state().rows.insert(format!("{collection}:{key}"), value);
            ready(Ok(()))
        }
        fn log(&self, message: &str) {
            self.state().logs.push(message.to_string());
        }
    }

    /// Each test its own repository key, so the per-key lock is not shared between tests.
    fn keyed(key: &str) -> CiTarget {
        CiTarget { key: key.into(), ..target() }
    }

    #[tokio::test]
    async fn a_red_default_branch_starts_one_fix_and_a_second_failing_run_does_not() {
        let fix = Fake::new(Some(failed("abc123def456", "10")));
        let target = keyed("t1");
        fix.tick(&target).await;
        fix.state().read = Some(failed("abc123def456", "11"));
        fix.tick(&target).await;
        let state = fix.state();
        assert_eq!(state.opened.len(), 1);
        assert!(state.opened[0].objective.contains("abc123def456"));
        assert!(state.opened[0].objective.contains("pull request against the default branch"));
        assert!(state.closed.is_empty());
    }

    #[tokio::test]
    async fn a_hook_for_another_failing_run_on_the_same_main_does_not_start_a_second_engineer() {
        let fix = Fake::new(None);
        let target = keyed("t2");
        receive(&fix, &target, Some(failed("abc123def456", "10"))).await.unwrap();
        receive(&fix, &target, Some(failed("abc123def456", "11"))).await.unwrap();
        assert_eq!(fix.state().opened.len(), 1);
    }

    #[tokio::test]
    async fn a_green_default_branch_closes_the_fix_and_a_later_breakage_can_start_again() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("t3");
        fix.tick(&target).await;
        fix.state().workstream = Some(WorkstreamSnap { status: "running".into(), archived: false });
        fix.state().read = Some(passed("abc123def456"));
        fix.tick(&target).await;
        assert_eq!(fix.state().closed.len(), 1);
        assert_eq!(fix.state().closed[0].task_status, "done");
        fix.state().read = Some(failed("fff999aaa111", "30"));
        fix.tick(&target).await;
        assert_eq!(fix.state().opened.len(), 2);
    }

    #[tokio::test]
    async fn a_fix_that_finishes_while_main_is_still_red_is_escalated_once() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("t4");
        fix.tick(&target).await;
        fix.state().workstream = Some(WorkstreamSnap { status: "failed".into(), archived: false });
        fix.state().read = Some(failed("abc123def456", "12"));
        fix.tick(&target).await;
        assert_eq!(fix.state().opened.len(), 1);
        assert_eq!(fix.state().recorded.len(), 1);
        assert!(fix.state().recorded[0].title.contains("Needs you"));
        fix.tick(&target).await;
        assert_eq!(fix.state().recorded.len(), 1);
    }

    #[tokio::test]
    async fn a_fix_ready_for_review_stays_the_one_in_flight() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("t5");
        fix.tick(&target).await;
        fix.state().workstream = Some(WorkstreamSnap { status: "ready_for_review".into(), archived: false });
        fix.state().read = Some(failed("abc123def456", "12"));
        fix.tick(&target).await;
        assert_eq!(fix.state().opened.len(), 1);
        assert!(fix.state().recorded.is_empty());
    }

    #[tokio::test]
    async fn a_red_reading_with_no_commit_does_not_start_an_engineer() {
        let fix = Fake::new(Some(CiSignal { status: "failed".into(), sha: "  ".into(), runs: vec![] }));
        fix.tick(&keyed("t6")).await;
        assert!(fix.state().opened.is_empty());
        assert!(fix.state().logs.iter().any(|line| line.contains("no commit")));
    }

    #[tokio::test]
    async fn a_refused_start_is_cancelled_and_retried_on_the_next_reading() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("t7");
        fix.state().open = Some(OpenedWork { task_id: Some("task_stuck".into()), workstream_id: None, state: "refused".into(), message: "Every agent slot is in use.".into() });
        fix.tick(&target).await;
        assert_eq!(fix.state().closed.len(), 1);
        assert_eq!(fix.state().closed[0].task_status, "cancelled");
        fix.state().open = Some(OpenedWork { task_id: Some("task_1".into()), workstream_id: Some("ws_1".into()), state: "started".into(), message: "started".into() });
        fix.tick(&target).await;
        assert_eq!(fix.state().opened.len(), 2);
    }

    #[test]
    fn a_feature_branch_hook_names_no_watched_target() {
        let targets = vec![target()];
        assert!(targets_for_notice(&targets, "acme/app", "feature").is_empty());
        assert_eq!(targets_for_notice(&targets, "ACME/app", "main").len(), 1);
    }

    #[test]
    fn decisions() {
        let watch = WatchState::default();
        assert_eq!(decide(Some(&failed("abc", "1")), &watch), CiAction::Dispatch);
        assert_eq!(decide(Some(&passed("abc")), &watch), CiAction::Ignore);
        assert_eq!(decide(Some(&CiSignal { status: "failed".into(), sha: String::new(), runs: vec![] }), &watch), CiAction::Report);
        let open = WatchState { attempts: 1, flight: Some(Flight { task_id: "t".into(), workstream_id: Some("w".into()), sha: "abc".into(), phase: "open".into() }), escalation_task_id: None };
        assert_eq!(decide(Some(&failed("def", "2")), &open), CiAction::Dedupe);
        assert_eq!(decide(Some(&passed("abc")), &open), CiAction::Close);
        let mut ended = open.clone();
        ended.flight.as_mut().unwrap().phase = "ended".into();
        assert_eq!(decide(Some(&failed("abc", "1")), &ended), CiAction::Escalate);
        assert_eq!(combine_signals(Some(failed("old", "1")), Some(passed("new"))).unwrap().status, "passed");
        let running = CiSignal { status: "running".into(), sha: "same".into(), runs: vec![] };
        assert_eq!(combine_signals(Some(failed("same", "1")), Some(running)).unwrap().status, "failed");
        assert_eq!(parse_watch(&serde_json::to_value(&open).unwrap()), open);
    }

    fn signed(body: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
        mac.update(body);
        format!("sha256={}", hex(&mac.finalize().into_bytes()))
    }

    #[test]
    fn webhook_bodies_become_default_branch_notices_and_a_signature_is_required() {
        let payload = json!({
            "action": "completed",
            "workflow_run": { "id": 582, "name": "CI", "head_branch": "main", "head_sha": "abc123def456", "conclusion": "failure", "html_url": "https://github.com/acme/app/actions/runs/582" },
            "repository": { "full_name": "acme/app", "default_branch": "main" },
        });
        let body = serde_json::to_vec(&payload).unwrap();
        let signature = signed(&body);
        let github = |sig: String| move |name: &str| (name == "x-hub-signature-256").then(|| sig.clone());
        assert!(verify_hook_signature(&body, github(signature.clone()), SECRET));
        assert!(!verify_hook_signature(&body, github(signature.clone()), "other-secret"));
        assert!(verify_hook_signature(&body, |name: &str| (name == "x-gitlab-token").then(|| SECRET.to_string()), SECRET));

        let headers = |name: &str| match name {
            "x-github-event" => Some("workflow_run".to_string()),
            "x-hub-signature-256" => Some(signature.clone()),
            _ => None,
        };
        assert!(matches!(accept_hook(Some(SECRET), headers, &body), Ok(HookNotice::Failure { .. })));
        assert_eq!(accept_hook(None, |_: &str| None, &body).unwrap_err().0, 503);
        assert_eq!(accept_hook(Some(SECRET), github("sha256=nope".into()), &body).unwrap_err().0, 401);
        let junk = b"not json";
        assert_eq!(accept_hook(Some(SECRET), github(signed(junk)), junk).unwrap_err().0, 400);

        let HookNotice::Failure { run, sha, .. } = parse_hook("workflow_run", &payload) else { panic!("a failure") };
        assert_eq!(run["url"], "https://github.com/acme/app/actions/runs/582");
        assert_eq!(decide(Some(&CiSignal { status: "failed".into(), sha, runs: vec![run] }), &WatchState::default()), CiAction::Dispatch);
        let feature = json!({
            "action": "completed",
            "check_suite": { "id": 9, "head_branch": "feature", "head_sha": "abc", "conclusion": "failure" },
            "repository": { "full_name": "acme/app", "default_branch": "main" },
        });
        assert_eq!(parse_hook("check_suite", &feature), HookNotice::Ignore);
        let pipeline = json!({
            "object_attributes": { "id": 3, "ref": "main", "sha": "abc123", "status": "success" },
            "project": { "path_with_namespace": "acme/app", "default_branch": "main" },
        });
        assert!(matches!(parse_hook("Pipeline Hook", &pipeline), HookNotice::Recheck { .. }));
        assert_eq!(parse_hook("ping", &json!({})), HookNotice::Ignore);
    }

    #[test]
    fn the_brief_keeps_the_failure_and_drops_credentials() {
        let runs = [run("10", Some("TOKEN=ghp_abcdefghijklmnopqrstuvwxyz123456\nexpected 1"))];
        let (_, objective) = fix_brief(&BriefInput { repository: "app", branch: "main", sha: "abc123def456", runs: &runs, ..BriefInput::default() });
        assert!(!objective.contains("ghp_"));
        assert!(objective.contains("[redacted]"));
        assert!(objective.contains("expected 1"));
        let detail = json!({ "jobs": [{ "id": "j", "name": "test", "status": "failed", "log": "glpat-secretvalue123456" }] });
        assert!(!logs_from_detail(&detail).unwrap().contains("glpat-"));
        assert_eq!(logs_from_detail(&json!({ "jobs": [] })), None);
    }

    #[test]
    fn a_head_rollup_becomes_the_signal_the_responder_decides_on() {
        let scope = json!({
            "branch": "main", "sha": "abc", "status": "failed",
            "checks": [
                { "name": "CI", "status": "failed", "runId": "10", "url": "https://ci.example/10" },
                { "name": "lint", "status": "passed", "runId": "11", "url": null },
            ],
        });
        let signal = signal_from_scope(&scope).unwrap();
        assert_eq!(signal.runs.iter().map(|run| run["id"].as_str().unwrap()).collect::<Vec<_>>(), ["10"]);
        assert_eq!(signal_from_scope(&json!({ "branch": "main", "sha": "abc", "status": "skipped", "checks": [] })), None);
    }

    #[test]
    fn the_backup_poll_defaults_to_15_minutes_and_can_be_turned_down_or_off() {
        assert_eq!(CI_POLL_MS, 15 * 60 * 1000);
        assert_eq!(ci_poll_interval_ms(None), CI_POLL_MS);
        assert_eq!(ci_poll_interval_ms(Some("60000")), 60_000);
        assert_eq!(ci_poll_interval_ms(Some("0")), 0);
        assert_eq!(ci_poll_interval_ms(Some("nope")), CI_POLL_MS);
    }

    async fn poll_published(fix: &Fake, target: &CiTarget, statuses: &Mutex<Vec<CiSignal>>) -> usize {
        // Each publish is delivered to the same watch, as `ci.status_changed` is.
        let published = Mutex::new(Vec::new());
        let count = poll_linked_default_branches(fix, std::slice::from_ref(target), |target, signal| {
            published.lock().unwrap().push((target, signal));
            async { Ok(()) }
        })
        .await
        .unwrap();
        for (target, signal) in published.into_inner().unwrap() {
            statuses.lock().unwrap().push(signal.clone());
            let delivered = signal_from_status_payload(&ci_status_payload(&target, &signal));
            receive(fix, &target, delivered).await.unwrap();
        }
        count
    }

    #[tokio::test]
    async fn a_backup_poll_starts_one_engineer_when_no_webhook_arrived_and_not_again() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("p1");
        let statuses = Mutex::new(Vec::new());
        assert_eq!(poll_published(&fix, &target, &statuses).await, 1);
        assert_eq!(fix.state().opened.len(), 1);
        assert_eq!(poll_published(&fix, &target, &statuses).await, 0, "the same red rollup is not published again");
        assert_eq!(fix.state().opened.len(), 1);
    }

    #[tokio::test]
    async fn a_backup_poll_after_the_webhook_does_not_start_a_second_engineer() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("p2");
        receive(&fix, &target, Some(failed("abc123def456", "1"))).await.unwrap();
        assert_eq!(poll_published(&fix, &target, &Mutex::new(Vec::new())).await, 1);
        assert_eq!(fix.state().opened.len(), 1);
    }

    #[tokio::test]
    async fn a_green_backup_poll_closes_the_fix() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("p3");
        let statuses = Mutex::new(Vec::new());
        poll_published(&fix, &target, &statuses).await;
        fix.state().workstream = Some(WorkstreamSnap { status: "running".into(), archived: false });
        fix.state().read = Some(passed("abc123def456"));
        assert_eq!(poll_published(&fix, &target, &statuses).await, 1);
        assert_eq!(fix.state().closed.iter().map(|work| work.workstream_id.clone()).collect::<Vec<_>>(), [Some("ws_1".to_string())]);
    }

    /* ── CI in the workflow ─────────────────────────────────────────── */

    fn ci_workflow(nodes: Vec<Value>, links: Vec<Value>) -> Value {
        let mut all_nodes = vec![
            json!({ "id": "planning", "title": "Planning", "plugin": "autopilot.planning", "agent": "autopilot.planning/pm", "order": 0, "lead": true }),
            json!({ "id": "engineering", "title": "Engineering", "plugin": "autopilot.engineering", "agent": engineering_agent(), "order": 1, "lead": false, "config": { "ci-attempts": 3 } }),
        ];
        all_nodes.extend(nodes);
        let mut all_links = vec![json!({ "from": "planning", "to": "engineering", "trigger": "ticket.ready" })];
        all_links.extend(links);
        json!({ "version": 1, "name": "With CI", "entry": "planning", "nodes": all_nodes, "links": all_links })
    }

    fn main_node() -> Value {
        json!({ "id": "main", "title": "Main branch CI", "plugin": CI_PLUGIN_ID, "agent": CI_MAIN_TRIGGER, "order": 2, "lead": false, "config": { "attribution": "any" } })
    }

    fn main_link() -> Value {
        json!({ "from": "main", "to": "engineering", "trigger": CI_STATUS_EVENT })
    }

    fn parsed(workflow: Value) -> ProjectWorkflow {
        let view = project_workflow(&json!({ "workflow": workflow }));
        assert_eq!(view.source, ProjectWorkflowSource::Saved, "a valid workflow");
        view.workflow
    }

    #[test]
    fn the_ci_plugin_contributes_only_the_main_trigger_and_engineering_sends_and_accepts_ci_failed() {
        let manifest: Value = serde_json::from_str(include_str!("../../../../plugins/ci-responder/plugin.json")).unwrap();
        let ids: Vec<&str> = manifest["contributes"].as_array().unwrap().iter().filter_map(|entry| entry["id"].as_str()).collect();
        assert_eq!(ids, ["main"], "no separate CI fix node is offered");
        assert_eq!(manifest["server"]["runtime"], "native");
        let engineering = builtin_node_containers().iter().find(|container| container.id == engineering_agent()).unwrap();
        assert!(engineering.subscribes.iter().any(|event| event == CI_STATUS_EVENT));
        assert!(engineering.subscribes.iter().any(|event| event == CI_FAILED_EVENT));
        assert!(engineering.emits.iter().any(|event| event == CI_FAILED_EVENT));
        assert_eq!(engineering.options.iter().find(|option| option.id == CI_ATTEMPTS_OPTION).unwrap().default, json!(2));
    }

    #[test]
    fn attribution_is_any_only_when_a_node_says_so() {
        assert_eq!(attribution_from(&[Some(&json!({ "attribution": "any" })), Some(&json!({}))]), CiAttribution::Any);
        assert_eq!(attribution_from(&[None, Some(&json!({}))]), CiAttribution::Merge);
    }

    #[test]
    fn neither_behaviour_is_on_by_default_only_a_saved_workflow_that_draws_it_acts() {
        assert_eq!(main_ci_node(&json!({})), None, "the default workflow lists no CI trigger");
        assert_eq!(main_ci_node(&json!({ "workflow": ci_workflow(vec![], vec![]) })), None);
        assert_eq!(main_ci_node(&json!({ "workflow": ci_workflow(vec![main_node()], vec![main_link()]) })), Some(("main".into(), true)));
        let legacy = ci_workflow(vec![json!({ "id": "fix", "title": "CI fix", "plugin": CI_PLUGIN_ID, "agent": CI_AGENT, "order": 3, "lead": false })], vec![]);
        assert_eq!(main_ci_node(&json!({ "workflow": legacy })), Some(("fix".into(), false)), "a workflow saved with CI fix keeps it");
        assert!(ci_failed_source(&project_workflow(&json!({})).workflow).is_none(), "the default workflow does not send ci.failed anywhere");
        assert!(ci_failed_source(&parsed(ci_workflow(vec![], vec![]))).is_none());
        let looped = parsed(ci_workflow(vec![], vec![json!({ "from": "engineering", "to": "engineering", "trigger": CI_FAILED_EVENT })]));
        assert_eq!(ci_failed_source(&looped).map(|node| node.id.as_str()), Some("engineering"));
    }

    /* ── Attribution ────────────────────────────────────────────────── */

    #[tokio::test]
    async fn a_merge_that_breaks_main_starts_one_fix_naming_the_checks_and_the_culprit() {
        let fix = Fake::new(Some(failed("abc123def456", "77")));
        fix.tick(&keyed("a1")).await;
        let state = fix.state();
        assert_eq!(state.opened.len(), 1);
        let brief = &state.opened[0].objective;
        assert!(brief.contains("https://ci.example/runs/77"));
        assert!(brief.contains("Culprit: the merge of #42 \"Add billing export\" (https://github.com/acme/app/pull/42) at `abc123def456`"));
        assert!(brief.contains("ticket task_merged"));
    }

    #[tokio::test]
    async fn a_red_main_no_merge_explains_is_reported_once_and_green_closes_the_report() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        fix.state().culprit = None;
        let target = keyed("a2");
        fix.tick(&target).await;
        fix.tick(&target).await;
        assert!(fix.state().opened.is_empty(), "no fixer is started for a breakage no merge explains");
        assert_eq!(fix.state().recorded.len(), 1);
        assert_eq!(fix.state().recorded[0].title, "Needs you: main CI is red with no merge to blame (abc123d)");
        fix.state().read = Some(passed("abc123def456"));
        fix.tick(&target).await;
        assert_eq!(
            fix.state().closed,
            [CloseWork { task_id: "task_needs_you".into(), workstream_id: None, task_status: "done", reason: "The default branch main is green again.".into() }]
        );
    }

    #[tokio::test]
    async fn a_trigger_set_to_any_red_head_starts_a_fix_with_no_merge_to_attribute() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        fix.state().culprit = None;
        fix.tick(&CiTarget { attribution: CiAttribution::Any, ..keyed("a3") }).await;
        assert_eq!(fix.state().opened.len(), 1);
        assert!(fix.state().recorded.is_empty());
        assert!(!fix.state().opened[0].objective.contains("Culprit"));
    }

    #[tokio::test]
    async fn green_merges_never_start_a_fix() {
        let fix = Fake::new(Some(passed("abc123def456")));
        fix.tick(&keyed("a4")).await;
        let state = fix.state();
        assert_eq!(state.opened.len() + state.recorded.len() + state.closed.len(), 0);
    }

    #[tokio::test]
    async fn recovery_closes_the_fix_and_a_later_breakage_is_a_new_attempt() {
        let fix = Fake::new(Some(failed("abc123def456", "1")));
        let target = keyed("a5");
        fix.tick(&target).await;
        fix.state().workstream = Some(WorkstreamSnap { status: "done".into(), archived: false });
        fix.state().read = Some(passed("f1x000000000"));
        fix.tick(&target).await;
        assert_eq!(fix.state().closed[0].task_id, "task_1");
        assert_eq!(fix.state().closed[0].task_status, "done");
        fix.state().read = Some(failed("bbb222ccc333", "1"));
        fix.tick(&target).await;
        assert_eq!(fix.state().opened.len(), 2, "a new breakage is a new attempt, not an escalation");
    }

    /* ── A ticket's branch ──────────────────────────────────────────── */

    #[derive(Default)]
    struct BranchState {
        reading: Option<CiSignal>,
        delivered: bool,
        sent: Vec<Value>,
        recorded: Vec<PersonWork>,
        rows: HashMap<String, Value>,
    }

    struct BranchFake(Mutex<BranchState>, BranchFailure);

    impl BranchFake {
        fn new(reading: Option<CiSignal>, attempts: u32, delivered: bool, workstream: &str) -> BranchFake {
            let failure = BranchFailure {
                project_id: "proj_1".into(),
                workstream_id: workstream.into(),
                repository_id: "repo_1".into(),
                branch: "agent/billing-export".into(),
                title: "Add billing export".into(),
                node_id: "branch".into(),
                attempts,
            };
            BranchFake(Mutex::new(BranchState { reading, delivered, ..BranchState::default() }), failure)
        }

        async fn respond(&self) -> BranchAction {
            respond_to_branch_failure(self, &self.1).await.unwrap()
        }

        fn set(&self, reading: CiSignal) {
            self.0.lock().unwrap().reading = Some(reading);
        }
    }

    impl BranchPorts for BranchFake {
        fn read_branch<'a>(&'a self, _failure: &'a BranchFailure) -> BoxFuture<'a, Option<CiSignal>> {
            ready(self.0.lock().unwrap().reading.clone())
        }
        fn branch_logs<'a>(&'a self, _repository_id: &'a str, runs: Vec<Value>) -> BoxFuture<'a, Vec<Value>> {
            ready(
                runs.into_iter()
                    .map(|mut run| {
                        run["log"] = json!("expected 2, got 3\nGITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123");
                        run
                    })
                    .collect(),
            )
        }
        fn send<'a>(&'a self, _failure: &'a BranchFailure, payload: Value) -> BoxFuture<'a, Result<bool>> {
            let mut state = self.0.lock().unwrap();
            state.sent.push(payload);
            ready(Ok(state.delivered))
        }
        fn record_person<'a>(&'a self, work: PersonWork) -> BoxFuture<'a, Result<Option<String>>> {
            self.0.lock().unwrap().recorded.push(work);
            ready(Ok(Some("task_branch_needs_you".into())))
        }
        fn branch_get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Value>> {
            ready(Ok(self.0.lock().unwrap().rows.get(key).cloned().unwrap_or(Value::Null)))
        }
        fn branch_put<'a>(&'a self, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
            self.0.lock().unwrap().rows.insert(key.to_string(), value);
            ready(Ok(()))
        }
        fn branch_log(&self, _message: &str) {}
    }

    #[tokio::test]
    async fn a_red_ticket_branch_goes_back_to_its_engineer_once_per_failing_commit() {
        let lane = BranchFake::new(Some(failed("aaa111bbb222", "5")), 2, true, "ws_b1");
        assert_eq!(lane.respond().await, BranchAction::Send);
        assert_eq!(lane.respond().await, BranchAction::Dedupe, "the same red commit is not sent twice");
        let state = lane.0.lock().unwrap();
        assert_eq!(state.sent.len(), 1);
        let sent = &state.sent[0];
        assert_eq!((sent["workstreamId"].as_str(), sent["sha"].as_str(), sent["attempt"].as_u64(), sent["attempts"].as_u64()), (Some("ws_b1"), Some("aaa111bbb222"), Some(1), Some(2)));
    }

    #[tokio::test]
    async fn a_ticket_branch_that_stays_red_is_escalated_after_its_attempts_once() {
        let lane = BranchFake::new(Some(failed("sha_one_0001", "1")), 2, true, "ws_b2");
        lane.respond().await;
        lane.set(failed("sha_two_0002", "1"));
        assert_eq!(lane.respond().await, BranchAction::Send);
        lane.set(failed("sha_three_03", "1"));
        assert_eq!(lane.respond().await, BranchAction::Escalate);
        lane.set(failed("sha_four_004", "1"));
        assert_eq!(lane.respond().await, BranchAction::Dedupe);
        let state = lane.0.lock().unwrap();
        assert_eq!(state.sent.len(), 2);
        assert_eq!(state.recorded.len(), 1);
        assert_eq!(state.recorded[0].title, "Needs you: Add billing export CI is still red (sha_thr)");
        assert!(state.recorded[0].objective.contains("after 2 automatic retries"));
    }

    #[tokio::test]
    async fn a_green_or_running_ticket_branch_is_left_alone_and_an_unlinked_red_one_is_not_counted() {
        assert_eq!(BranchFake::new(Some(passed("abc")), 2, true, "ws_b3").respond().await, BranchAction::Ignore);
        let running = CiSignal { status: "running".into(), sha: "abc".into(), runs: vec![] };
        assert_eq!(BranchFake::new(Some(running), 2, true, "ws_b4").respond().await, BranchAction::Ignore);
        let unlinked = BranchFake::new(Some(failed("abc123def456", "1")), 2, false, "ws_b5");
        assert_eq!(unlinked.respond().await, BranchAction::Ignore);
        assert_eq!(unlinked.respond().await, BranchAction::Ignore, "nothing was sent, so nothing is deduped either");
        assert!(unlinked.0.lock().unwrap().recorded.is_empty());
    }

    #[test]
    fn branch_decisions() {
        let fresh = BranchWatch::default();
        assert_eq!(decide_branch(Some(&failed("a", "1")), &fresh, 2), BranchAction::Send);
        assert_eq!(decide_branch(Some(&CiSignal { status: "failed".into(), sha: String::new(), runs: vec![] }), &fresh, 2), BranchAction::Dedupe);
        assert_eq!(decide_branch(Some(&failed("a", "1")), &BranchWatch { sha: Some("a".into()), attempts: 1, ..fresh.clone() }, 2), BranchAction::Dedupe);
        assert_eq!(decide_branch(Some(&failed("b", "1")), &BranchWatch { sha: Some("a".into()), attempts: 2, ..fresh.clone() }, 2), BranchAction::Escalate);
        assert_eq!(decide_branch(Some(&failed("c", "1")), &BranchWatch { sha: Some("b".into()), attempts: 2, escalation_task_id: Some("t".into()) }, 2), BranchAction::Dedupe);
        assert_eq!(decide_branch(Some(&failed("a", "1")), &fresh, 0), BranchAction::Send, "at least one attempt");
        assert_eq!(decide_branch(None, &fresh, 2), BranchAction::Ignore);
    }

    #[test]
    fn the_native_plugin_handles_ci_status_on_engineering_and_the_legacy_fix_node() {
        let plugin = super::super::native::native_plugin(CI_PLUGIN_ID).expect("registered");
        let bindings: Vec<(String, &str)> = plugin.workflow().into_iter().map(|binding| (binding.agent, binding.event)).collect();
        assert_eq!(bindings, [(engineering_agent().to_string(), CI_STATUS_EVENT), (CI_AGENT.to_string(), CI_STATUS_EVENT)]);
    }
}
