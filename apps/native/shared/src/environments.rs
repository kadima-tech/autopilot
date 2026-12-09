//! The project page's environments: the inventory a project declares, the
//! state a provider last reported, the production candidate beneath it, and
//! the guarded release.
//!
//! The types mirror `packages/contracts/src/environments.ts`. Unknown and
//! stale readings are named rather than replaced by a healthy default, and a
//! release payload always carries the environment and version the user saw.

use crate::api::ApiClient;
use crate::de;
use crate::present::{relative_time, Tone};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentLedger {
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::vec")]
    pub environments: Vec<EnvironmentView>,
    #[serde(deserialize_with = "de::opt")]
    pub production: Option<EnvironmentView>,
    #[serde(deserialize_with = "de::opt")]
    pub candidate: Option<ReleaseCandidate>,
    #[serde(deserialize_with = "de::vec")]
    pub releases: Vec<ReleaseRecord>,
    /// Whether the project's playbook has a release runbook, which a release needs.
    #[serde(deserialize_with = "de::flag")]
    pub runbook: bool,
}

impl EnvironmentLedger {
    /// The production environment, falling back to a row the server sent in
    /// `environments` when the convenience field is absent.
    pub fn production_environment(&self) -> Option<&EnvironmentView> {
        self.production.as_ref().or_else(|| {
            self.environments
                .iter()
                .find(|env| env.kind == "production")
        })
    }

    pub fn candidate_label(&self) -> String {
        self.candidate
            .as_ref()
            .map(candidate_label)
            .unwrap_or_else(|| "No merged change is ready".to_owned())
    }

    /// A release is offered only when every blocker has cleared and a
    /// candidate exists. The server re-checks both; this is the UI's cue.
    pub fn release_ready(&self) -> bool {
        self.candidate
            .as_ref()
            .is_some_and(|candidate| candidate.version.is_some() && candidate.commit.is_some())
            && self
                .production_environment()
                .is_some_and(|env| env.blockers.is_empty())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentView {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    /// `production`, `staging`, `preview`, `development` or `custom`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub provider: String,
    #[serde(deserialize_with = "de::flag")]
    pub protected: bool,
    #[serde(deserialize_with = "de::flag")]
    pub derived: bool,
    /// The application (repository) this environment belongs to.
    #[serde(deserialize_with = "de::opt_string")]
    pub repository_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub repository_name: Option<String>,
    /// How its deployed version is read, when detected or configured.
    #[serde(deserialize_with = "de::opt")]
    pub release_flow: Option<ReleaseFlow>,
    /// What automatic detection found, when the environment was not declared by hand.
    #[serde(deserialize_with = "de::opt")]
    pub detection: Option<Detection>,
    #[serde(deserialize_with = "de::number")]
    pub sort_order: i64,
    #[serde(deserialize_with = "de::vec")]
    pub required_checks: Vec<EnvironmentRequirement>,
    #[serde(deserialize_with = "de::vec")]
    pub required_flags: Vec<EnvironmentRequirement>,
    pub state: EnvironmentState,
    #[serde(deserialize_with = "de::vec")]
    pub blockers: Vec<EnvironmentBlocker>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
}

/// Where a deployed version is read from, plus what marks a release.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseFlow {
    /// `deployment`, `workflow`, `tag` or `branch`.
    #[serde(deserialize_with = "de::string")]
    pub read_from: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub branch: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub tag: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub workflow: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub deployment: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Detection {
    /// `high`, `medium` or `low`.
    #[serde(deserialize_with = "de::string")]
    pub confidence: String,
    #[serde(deserialize_with = "de::string")]
    pub source: String,
    #[serde(deserialize_with = "de::vec")]
    pub evidence: Vec<String>,
    #[serde(deserialize_with = "de::string")]
    pub detected_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentRequirement {
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentState {
    /// `healthy`, `degraded`, `down` or `unknown`.
    #[serde(deserialize_with = "de::string")]
    pub health: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub version: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub commit: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub deployed_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub checked_at: Option<String>,
    /// `provider`, `last-known` or `unknown`.
    #[serde(deserialize_with = "de::string")]
    pub source: String,
    #[serde(deserialize_with = "de::flag")]
    pub stale: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub detail: Option<String>,
    #[serde(deserialize_with = "de::vec")]
    pub checks: Vec<EnvironmentCheck>,
    #[serde(deserialize_with = "de::vec")]
    pub flags: Vec<EnvironmentFlag>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentCheck {
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    /// `passed`, `failed`, `pending` or `unknown`.
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentFlag {
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::flag")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentBlocker {
    /// `state`, `check`, `flag`, `dependent_feature`, `candidate` or `release`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseCandidate {
    #[serde(deserialize_with = "de::opt_string")]
    pub version: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub commit: Option<String>,
    /// `repository` or `unknown`.
    #[serde(deserialize_with = "de::string")]
    pub source: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub detected_at: Option<String>,
    #[serde(deserialize_with = "de::vec")]
    pub features: Vec<CandidateFeature>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CandidateFeature {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseRecord {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub environment_id: String,
    #[serde(deserialize_with = "de::string")]
    pub environment_name: String,
    #[serde(deserialize_with = "de::string")]
    pub version: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub commit: Option<String>,
    /// `blocked`, `running`, `succeeded` or `failed`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub triggered_by: String,
    #[serde(deserialize_with = "de::string")]
    pub message: String,
    #[serde(deserialize_with = "de::vec")]
    pub blockers: Vec<EnvironmentBlocker>,
    /// The release agent's workstream, when an agent carried the release out.
    #[serde(deserialize_with = "de::opt_string")]
    pub workstream_id: Option<String>,
    /// The status before, each check, each runbook step and the status after.
    #[serde(deserialize_with = "de::vec")]
    pub steps: Vec<ReleaseStep>,
    /// The runbook step a failed release stopped at.
    #[serde(deserialize_with = "de::opt_string")]
    pub failed_step: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub finished_at: Option<String>,
}

/// One entry of a release's record.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseStep {
    /// `status`, `check` or `step`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    /// `passed`, `failed`, `skipped` or `info`.
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub detail: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub at: String,
}

impl ApiClient {
    /// `GET /api/projects/:id/environments`.
    pub fn environment_ledger(&self, project_id: &str) -> crate::api::ApiResult<EnvironmentLedger> {
        #[derive(Deserialize)]
        struct Body {
            ledger: EnvironmentLedger,
        }
        let body: Body = self.get_json(&format!("/api/projects/{project_id}/environments"))?;
        Ok(body.ledger)
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "production" => "Production",
        "staging" => "Staging",
        "preview" => "Preview",
        "development" => "Development",
        _ => "Custom",
    }
}

pub fn health_label(health: &str) -> &'static str {
    match health {
        "healthy" => "Healthy",
        "degraded" => "Degraded",
        "down" => "Down",
        _ => "Unknown",
    }
}

pub fn check_state_label(state: &str) -> &'static str {
    match state {
        "passed" => "Passed",
        "failed" => "Failed",
        "pending" => "Pending",
        _ => "Unknown",
    }
}

/// The source names a release flow can read from, in the order the form offers them.
pub const READ_FROM: [&str; 4] = ["deployment", "workflow", "tag", "branch"];

pub fn read_from_label(read_from: &str) -> &'static str {
    match read_from {
        "deployment" => "Deployment records",
        "workflow" => "CI workflow",
        "tag" => "Release tag",
        "branch" => "Branch head",
        _ => "Not read",
    }
}

pub fn confidence_label(confidence: &str) -> &'static str {
    match confidence {
        "high" => "High confidence",
        "medium" => "Medium confidence",
        _ => "Low confidence",
    }
}

pub fn confidence_tone(confidence: &str) -> Tone {
    match confidence {
        "high" => Tone::Green,
        "medium" => Tone::Amber,
        _ => Tone::Faint,
    }
}

/// `Release tag · v* · on main`: how the deployed version is read.
pub fn release_flow_line(flow: &ReleaseFlow) -> String {
    let subject = match flow.read_from.as_str() {
        "deployment" => flow.deployment.as_deref(),
        "workflow" => flow.workflow.as_deref(),
        "tag" => flow.tag.as_deref(),
        _ => flow.branch.as_deref(),
    };
    let mut parts = vec![read_from_label(&flow.read_from).to_owned()];
    parts.extend(subject.map(str::to_owned));
    if flow.read_from != "branch" {
        parts.extend(flow.branch.as_deref().map(|branch| format!("on {branch}")));
    }
    parts.join(" · ")
}

/// Where an environment's configuration came from, for the line under its name.
pub fn provenance_line(environment: &EnvironmentView) -> String {
    match (&environment.detection, &environment.release_flow) {
        (Some(detection), _) => format!(
            "Detected · {} · {}",
            confidence_label(&detection.confidence),
            detection.source
        ),
        (None, Some(_)) => "Configured manually".to_owned(),
        (None, None) if environment.derived => {
            "Nothing detected yet · configure how it is deployed".to_owned()
        }
        (None, None) => "No release flow configured".to_owned(),
    }
}

pub fn release_status_label(status: &str) -> &'static str {
    match status {
        "blocked" => "Blocked",
        "running" => "Releasing",
        "succeeded" => "Released",
        "failed" => "Failed",
        _ => "Unknown",
    }
}

pub fn health_tone(health: &str) -> Tone {
    match health {
        "healthy" => Tone::Green,
        "degraded" => Tone::Amber,
        "down" => Tone::Red,
        _ => Tone::Faint,
    }
}

pub fn release_tone(status: &str) -> Tone {
    match status {
        "succeeded" => Tone::Green,
        "failed" => Tone::Red,
        "running" => Tone::Amber,
        _ => Tone::Faint,
    }
}

pub fn blocker_kind_label(kind: &str) -> &'static str {
    match kind {
        "check" => "Check",
        "flag" => "Feature flag",
        "dependent_feature" => "Dependent feature",
        "candidate" => "Candidate",
        "release" => "Release",
        _ => "State",
    }
}

/// The deployed identity and health, or an explicit unknown. Never a guess.
pub fn state_line(state: &EnvironmentState) -> String {
    let identity = state
        .commit
        .as_deref()
        .map(|commit| commit.chars().take(7).collect::<String>())
        .or_else(|| state.version.clone())
        .unwrap_or_else(|| "No deployed version".to_owned());
    if state.source == "unknown" {
        return format!("{identity} · state unknown");
    }
    format!(
        "{identity} · {}",
        health_label(&state.health).to_lowercase()
    )
}

/// The line under an environment's name in the inventory.
pub fn environment_summary(environment: &EnvironmentView) -> String {
    let mut line = format!(
        "{} · {}",
        kind_label(&environment.kind),
        state_line(&environment.state)
    );
    if environment.state.stale {
        line.push_str(" · stale");
    }
    line
}

/// `checked 5m ago`, or why no time can be shown.
pub fn checked_label(state: &EnvironmentState, now: i64) -> String {
    match &state.checked_at {
        None => "Never checked".to_owned(),
        Some(at) => format!("Checked {}", relative_time(at, now)),
    }
}

pub fn blocker_line(blocker: &EnvironmentBlocker) -> String {
    if blocker.detail.is_empty() {
        blocker.label.clone()
    } else {
        format!("{} — {}", blocker.label, blocker.detail)
    }
}

pub fn release_blocker_line(blocker: &EnvironmentBlocker) -> String {
    format!(
        "{} · {}",
        blocker_kind_label(&blocker.kind),
        blocker_line(blocker)
    )
}

/// The candidate's short version, or the honest "nothing ready" sentence.
pub fn candidate_label(candidate: &ReleaseCandidate) -> String {
    candidate
        .version
        .clone()
        .or_else(|| candidate.commit.clone())
        .unwrap_or_else(|| "No merged change is ready".to_owned())
}

/// The release record's one-line outcome. A release the agent has not
/// named a version for yet says only where it goes.
pub fn release_line(release: &ReleaseRecord, now: i64) -> String {
    let when = relative_time(&release.created_at, now);
    let target = if release.version.is_empty() {
        format!("to {}", release.environment_name)
    } else {
        format!("{} to {}", release.version, release.environment_name)
    };
    let mut parts = vec![release_status_label(&release.status).to_owned(), target];
    if let Some(step) = release.failed_step.as_deref().filter(|step| !step.is_empty()) {
        parts.push(format!("stopped at {step}"));
    }
    if !release.message.is_empty() {
        parts.push(release.message.clone());
    }
    parts.push(when);
    parts.join(" · ")
}

/// One line for an entry of a release's record, worded by the contract.
pub fn release_step_line(step: &ReleaseStep) -> String {
    use autopilot_contracts::environments as contract;
    let step = contract::ReleaseStep {
        kind: contract::ReleaseStepKind::from_wire(&step.kind).unwrap_or(contract::ReleaseStepKind::Step),
        name: step.name.clone(),
        state: contract::ReleaseStepState::from_wire(&step.state).unwrap_or(contract::ReleaseStepState::Info),
        detail: step.detail.clone(),
        at: step.at.clone(),
    };
    contract::release_step_line(&step)
}

pub fn release_step_tone(step: &ReleaseStep) -> Tone {
    match step.state.as_str() {
        "passed" => Tone::Green,
        "failed" => Tone::Red,
        _ => Tone::Faint,
    }
}

/// One environment's tracked deployment status, as the Planning header shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusChip {
    /// `Production · a1b2c3d · healthy`, or `Production · status unknown`.
    pub label: String,
    pub tone: Tone,
    /// Why the status reads as it does: the provider's detail, staleness or why it is unknown.
    pub detail: String,
}

pub fn status_chip(environment: &EnvironmentView, now: i64) -> StatusChip {
    let state = &environment.state;
    if state.source == "unknown" || state.source.is_empty() {
        return StatusChip {
            label: format!("{} · status unknown", environment.name),
            tone: Tone::Faint,
            detail: state
                .detail
                .clone()
                .unwrap_or_else(|| "Nothing reports this environment's deployments yet.".to_owned()),
        };
    }
    let mut label = format!("{} · {}", environment.name, state_line(state));
    let mut tone = health_tone(&state.health);
    let mut detail = vec![checked_label(state, now)];
    if state.stale {
        label.push_str(" · stale");
        tone = Tone::Amber;
        detail.push("This reading is old; the provider has not reported since.".to_owned());
    }
    detail.extend(state.detail.clone().filter(|detail| !detail.is_empty()));
    StatusChip { label, tone, detail: detail.join(". ") }
}

/// What the Release button can do for this project now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseAction {
    /// Start the release agent for this environment.
    Start { environment_id: String, environment_name: String },
    /// A release is running; the button waits for it.
    Running,
    /// Nothing can start; the sentence says why.
    Unavailable(String),
}

pub const NO_RUNBOOK: &str = "No release runbook: add the release steps to the project's playbook (Projects → Playbook → Release runbook) to release from here.";
pub const NO_PRODUCTION: &str = "No production environment: add one under the project's Environments to release from here.";

pub fn release_action(ledger: &EnvironmentLedger) -> ReleaseAction {
    if !ledger.runbook {
        return ReleaseAction::Unavailable(NO_RUNBOOK.to_owned());
    }
    if ledger.releases.iter().any(|release| release.status == "running") {
        return ReleaseAction::Running;
    }
    match ledger.production_environment() {
        Some(env) => ReleaseAction::Start {
            environment_id: env.id.clone(),
            environment_name: env.name.clone(),
        },
        None => ReleaseAction::Unavailable(NO_PRODUCTION.to_owned()),
    }
}

/// The `release.start` command: the release agent for one environment.
pub fn start_release_command(project_id: &str, environment_id: &str) -> (&'static str, Value) {
    (
        "release.start",
        json!({ "projectId": project_id, "environmentId": environment_id }),
    )
}

/// The `/api/commands` body for one production release.
///
/// The two confirmation strings are the environment name and version exactly
/// as the dialog showed them; the server refuses anything else.
pub fn release_payload(
    project_id: &str,
    environment: &EnvironmentView,
    candidate: &ReleaseCandidate,
) -> Option<Value> {
    let version = candidate.version.clone()?;
    Some(json!({
        "type": "environment.release",
        "payload": {
            "projectId": project_id,
            "environmentId": environment.id,
            "version": version,
            "commit": candidate.commit,
            "confirm": true,
            "confirmEnvironment": environment.name,
            "confirmVersion": version,
        }
    }))
}

/// The command wrapper `ApiClient::command` expects (kind, payload).
pub fn release_command(
    project_id: &str,
    environment: &EnvironmentView,
    candidate: &ReleaseCandidate,
) -> Option<(&'static str, Value)> {
    let body = release_payload(project_id, environment, candidate)?;
    Some(("environment.release", body["payload"].clone()))
}

/// One comma-separated requirement list as the declare payload expects it.
///
/// A bare key gets the key as its label; `"smoke=Smoke tests"` names it. Empty
/// entries and duplicates are dropped so a trailing comma is harmless.
pub fn requirement_list(text: &str) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    text.split(',')
        .filter_map(|entry| {
            let entry = entry.trim();
            if entry.is_empty() {
                return None;
            }
            let (key, label) = entry
                .split_once('=')
                .map(|(key, label)| (key.trim(), label.trim()))
                .unwrap_or((entry, entry));
            if key.is_empty() || !seen.insert(key.to_owned()) {
                return None;
            }
            let label = if label.is_empty() { key } else { label };
            Some(json!({ "key": key, "label": label }))
        })
        .collect()
}

/// The inverse of [`requirement_list`], for prefilling an edit form.
pub fn requirement_keys(requirements: &[EnvironmentRequirement]) -> String {
    requirements
        .iter()
        .map(|requirement| {
            if requirement.label == requirement.key {
                requirement.key.clone()
            } else {
                format!("{}={}", requirement.key, requirement.label)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the environment form holds: every field as the user typed or chose it.
#[derive(Debug, Clone, Default)]
pub struct EnvironmentDraft<'a> {
    pub environment_id: Option<&'a str>,
    pub name: &'a str,
    pub kind: &'a str,
    pub url: &'a str,
    pub provider: &'a str,
    pub checks: &'a str,
    pub flags: &'a str,
    /// The application's repository id; empty for none.
    pub repository_id: &'a str,
    /// One of [`READ_FROM`]; empty leaves the environment without a release flow.
    pub read_from: &'a str,
    pub branch: &'a str,
    pub tag: &'a str,
    pub workflow: &'a str,
    pub deployment: &'a str,
}

fn text_or_null(value: &str) -> Value {
    let value = value.trim();
    if value.is_empty() {
        Value::Null
    } else {
        Value::String(value.to_owned())
    }
}

/// The release flow of a draft; null when no source is chosen.
fn release_flow_value(draft: &EnvironmentDraft) -> Value {
    if draft.read_from.is_empty() {
        return Value::Null;
    }
    json!({
        "readFrom": draft.read_from,
        "branch": text_or_null(draft.branch),
        "tag": text_or_null(draft.tag),
        "workflow": text_or_null(draft.workflow),
        "deployment": text_or_null(draft.deployment),
    })
}

/// The `/api/commands` payload for a new or edited environment.
pub fn declare_payload(project_id: &str, draft: &EnvironmentDraft) -> Value {
    json!({
        "type": "environment.declare",
        "payload": {
            "projectId": project_id,
            "environmentId": draft.environment_id,
            "name": draft.name.trim(),
            "kind": draft.kind,
            "url": draft.url.trim(),
            "provider": if draft.provider.trim().is_empty() { "none" } else { draft.provider.trim() },
            "repositoryId": text_or_null(draft.repository_id),
            "releaseFlow": release_flow_value(draft),
            "requiredChecks": requirement_list(draft.checks),
            "requiredFlags": requirement_list(draft.flags),
        }
    })
}

pub fn declare_command(project_id: &str, draft: &EnvironmentDraft) -> (&'static str, Value) {
    let body = declare_payload(project_id, draft);
    ("environment.declare", body["payload"].clone())
}

/// The command that asks the control plane to look at the repositories again.
pub fn detect_command(project_id: &str) -> (&'static str, Value) {
    ("environment.detect", json!({ "projectId": project_id }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state(overrides: Value) -> EnvironmentState {
        let mut value = json!({
            "health": "healthy",
            "version": "1.4.0",
            "commit": "a1b2c3d4e5f6a7b8",
            "checkedAt": "2026-11-13T11:59:00.000Z",
            "source": "provider",
            "stale": false
        });
        for (key, replacement) in overrides.as_object().unwrap() {
            value[key] = replacement.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn environment(overrides: Value) -> EnvironmentView {
        let mut value = json!({
            "id": "env_1",
            "projectId": "p1",
            "name": "Production",
            "kind": "production",
            "protected": true,
            "provider": "none",
            "state": {
                "health": "healthy",
                "version": "1.4.0",
                "commit": "a1b2c3d4e5f6a7b8",
                "checkedAt": "2026-11-13T11:59:00.000Z",
                "source": "provider",
                "stale": false
            },
            "blockers": []
        });
        for (key, replacement) in overrides.as_object().unwrap() {
            value[key] = replacement.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_ledger_reads_its_environments_candidate_and_releases() {
        let ledger: EnvironmentLedger = serde_json::from_value(json!({
            "projectId": "p1",
            "environments": [{
                "id": "env_1", "projectId": "p1", "name": "Production", "kind": "production",
                "protected": true, "provider": "none",
                "state": { "health": "unknown", "source": "unknown" },
                "blockers": [{ "kind": "state", "key": "unknown", "label": "Deployment state is unknown", "detail": "Connect one." }]
            }, {
                "id": "env_2", "projectId": "p1", "name": "Preview", "kind": "preview",
                "protected": false, "provider": "none",
                "state": { "health": "healthy", "version": "2.0.0", "source": "provider" },
                "blockers": []
            }],
            "candidate": {
                "version": "a1b2c3d", "commit": "a1b2c3d4e5f6", "source": "repository",
                "features": [{ "id": "ptask_1", "title": "Checkout", "status": "done" }]
            },
            "releases": [{ "id": "rel_1", "environmentId": "env_1", "environmentName": "Production",
                "version": "a1b2c3d", "status": "succeeded", "triggeredBy": "alice",
                "message": "Deployed", "createdAt": "2026-11-13T11:00:00.000Z" }]
        }))
        .unwrap();
        assert_eq!(ledger.environments.len(), 2);
        assert_eq!(
            ledger.candidate.as_ref().unwrap().features[0].title,
            "Checkout"
        );
        assert_eq!(ledger.releases[0].triggered_by, "alice");
        assert_eq!(ledger.production_environment().unwrap().id, "env_1");
        assert!(!ledger.release_ready());
    }

    #[test]
    fn state_lines_name_unknown_and_stale_instead_of_pretending() {
        assert_eq!(state_line(&state(json!({}))), "a1b2c3d · healthy");
        let unknown = state(json!({
            "health": "unknown", "source": "unknown", "version": null, "commit": null
        }));
        assert_eq!(state_line(&unknown), "No deployed version · state unknown");
        let stale = environment(json!({
            "state": {
                "health": "healthy",
                "version": "1.4.0",
                "commit": "a1b2c3d4e5f6a7b8",
                "checkedAt": "2026-11-13T11:59:00.000Z",
                "source": "provider",
                "stale": true
            }
        }));
        assert!(environment_summary(&stale).ends_with("· stale"));
        assert_eq!(
            environment_summary(&environment(json!({ "kind": "preview" }))),
            "Preview · a1b2c3d · healthy"
        );
    }

    #[test]
    fn checked_and_release_labels_are_readable() {
        let now = crate::present::parse_iso_seconds("2026-11-13T12:00:00.000Z").unwrap();
        assert_eq!(checked_label(&state(json!({})), now), "Checked 1m ago");
        assert_eq!(
            checked_label(&state(json!({ "checkedAt": null })), now),
            "Never checked"
        );
        let release = ReleaseRecord {
            status: "failed".into(),
            version: "a1b2c3d".into(),
            environment_name: "Production".into(),
            message: "Deploy refused (403).".into(),
            created_at: "2026-11-13T11:55:00.000Z".into(),
            ..Default::default()
        };
        assert_eq!(
            release_line(&release, now),
            "Failed · a1b2c3d to Production · Deploy refused (403). · 5m ago"
        );
        assert_eq!(release_tone("failed"), Tone::Red);
        assert_eq!(blocker_kind_label("flag"), "Feature flag");
    }

    #[test]
    fn a_release_the_agent_carries_out_reads_its_steps_and_where_it_stopped() {
        let now = crate::present::parse_iso_seconds("2026-11-13T12:00:00.000Z").unwrap();
        let release: ReleaseRecord = serde_json::from_value(json!({
            "id": "rel_2", "environmentName": "Production", "version": "", "status": "failed",
            "message": "Tag pushed; nothing published", "failedStep": "Publish",
            "workstreamId": "ws_rel", "createdAt": "2026-11-13T11:58:00.000Z",
            "steps": [
                { "kind": "status", "name": "Production before the release", "state": "info", "detail": "Production · a1b2c3d · healthy", "at": "t" },
                { "kind": "check", "name": "Tests", "state": "passed", "detail": "212 passed", "at": "t" },
                { "kind": "step", "name": "Publish", "state": "failed", "detail": "403 from npm", "at": "t" }
            ]
        }))
        .unwrap();
        assert_eq!(
            release_line(&release, now),
            "Failed · to Production · stopped at Publish · Tag pushed; nothing published · 2m ago"
        );
        assert_eq!(release.workstream_id.as_deref(), Some("ws_rel"));
        assert_eq!(release_step_line(&release.steps[1]), "Check · Tests: Passed — 212 passed");
        assert_eq!(release_step_tone(&release.steps[2]), Tone::Red);
        assert_eq!(release_step_line(&release.steps[0]), "Status · Production before the release: Noted — Production · a1b2c3d · healthy");
    }

    #[test]
    fn a_status_chip_names_unknown_and_stale_status() {
        let now = crate::present::parse_iso_seconds("2026-11-13T12:00:00.000Z").unwrap();
        let chip = status_chip(&environment(json!({})), now);
        assert_eq!(chip.label, "Production · a1b2c3d · healthy");
        assert_eq!(chip.tone, Tone::Green);
        let unknown = status_chip(
            &environment(json!({ "state": { "health": "unknown", "source": "unknown", "detail": "No state provider is connected for this environment." } })),
            now,
        );
        assert_eq!(unknown.label, "Production · status unknown");
        assert_eq!(unknown.detail, "No state provider is connected for this environment.");
        let stale = status_chip(
            &environment(json!({ "state": { "health": "healthy", "commit": "a1b2c3d4", "source": "last-known", "stale": true, "checkedAt": "2026-11-13T10:00:00.000Z" } })),
            now,
        );
        assert_eq!(stale.label, "Production · a1b2c3d · healthy · stale");
        assert_eq!(stale.tone, Tone::Amber);
    }

    #[test]
    fn the_release_button_needs_a_runbook_and_waits_for_a_running_release() {
        let mut ledger: EnvironmentLedger = serde_json::from_value(json!({
            "projectId": "p1",
            "environments": [{ "id": "env_1", "name": "Production", "kind": "production", "state": { "source": "unknown" } }],
            "releases": []
        }))
        .unwrap();
        assert_eq!(release_action(&ledger), ReleaseAction::Unavailable(NO_RUNBOOK.to_owned()));
        ledger.runbook = true;
        assert_eq!(
            release_action(&ledger),
            ReleaseAction::Start { environment_id: "env_1".into(), environment_name: "Production".into() }
        );
        ledger.releases.push(ReleaseRecord { status: "running".into(), ..Default::default() });
        assert_eq!(release_action(&ledger), ReleaseAction::Running);
        ledger.releases.clear();
        ledger.environments.clear();
        assert_eq!(release_action(&ledger), ReleaseAction::Unavailable(NO_PRODUCTION.to_owned()));
        assert_eq!(
            start_release_command("p1", "env_1"),
            ("release.start", json!({ "projectId": "p1", "environmentId": "env_1" }))
        );
    }

    #[test]
    fn release_payload_names_the_environment_and_version_the_user_saw() {
        let env = environment(json!({}));
        let candidate: ReleaseCandidate = serde_json::from_value(json!({
            "version": "a1b2c3d", "commit": "a1b2c3d4e5f6", "source": "repository"
        }))
        .unwrap();
        let payload = release_payload("p1", &env, &candidate).unwrap();
        assert_eq!(payload["payload"]["confirm"], true);
        assert_eq!(payload["payload"]["confirmEnvironment"], "Production");
        assert_eq!(payload["payload"]["confirmVersion"], "a1b2c3d");
        assert_eq!(payload["payload"]["environmentId"], "env_1");
        assert_eq!(payload["payload"]["version"], "a1b2c3d");
        assert_eq!(payload["payload"]["commit"], "a1b2c3d4e5f6");

        let (kind, body) = release_command("p1", &env, &candidate).unwrap();
        assert_eq!(kind, "environment.release");
        assert_eq!(body["confirmVersion"], "a1b2c3d");
    }

    #[test]
    fn declare_payload_trims_and_reads_requirement_lists() {
        let (kind, body) = declare_command(
            "p1",
            &EnvironmentDraft {
                name: "  Staging ",
                kind: "staging",
                url: " https://staging.test ",
                provider: "none",
                checks: " smoke, health=Health check, , smoke ",
                flags: "new-checkout=New checkout",
                ..Default::default()
            },
        );
        assert_eq!(kind, "environment.declare");
        assert_eq!(body["name"], "Staging");
        assert_eq!(body["url"], "https://staging.test");
        assert_eq!(body["kind"], "staging");
        assert_eq!(body["requiredChecks"].as_array().unwrap().len(), 2);
        assert_eq!(body["requiredChecks"][0]["key"], "smoke");
        assert_eq!(body["requiredChecks"][0]["label"], "smoke");
        assert_eq!(body["requiredChecks"][1]["label"], "Health check");
        assert_eq!(body["requiredFlags"][0]["key"], "new-checkout");
        assert_eq!(body["environmentId"], Value::Null);
        assert_eq!(body["repositoryId"], Value::Null);
        assert_eq!(body["releaseFlow"], Value::Null);
    }

    #[test]
    fn a_draft_with_a_source_sends_its_application_and_release_flow() {
        let (_, body) = declare_command(
            "p1",
            &EnvironmentDraft {
                environment_id: Some("env_1"),
                name: "Production",
                kind: "production",
                repository_id: " repo_1 ",
                read_from: "tag",
                branch: "main",
                tag: " v* ",
                ..Default::default()
            },
        );
        assert_eq!(body["repositoryId"], "repo_1");
        assert_eq!(body["releaseFlow"]["readFrom"], "tag");
        assert_eq!(body["releaseFlow"]["tag"], "v*");
        assert_eq!(body["releaseFlow"]["branch"], "main");
        assert_eq!(body["releaseFlow"]["workflow"], Value::Null);
        assert_eq!(detect_command("p1").0, "environment.detect");
    }

    #[test]
    fn detection_and_flow_read_as_plain_sentences() {
        let environment = environment(json!({
            "repositoryName": "web",
            "detection": {
                "confidence": "high",
                "source": "GitHub deployments",
                "evidence": ["GitHub environment production has 3 deployments."],
                "detectedAt": "2026-11-13T11:00:00.000Z"
            },
            "releaseFlow": { "readFrom": "tag", "tag": "v*", "branch": "main" }
        }));
        assert_eq!(
            provenance_line(&environment),
            "Detected · High confidence · GitHub deployments"
        );
        assert_eq!(
            release_flow_line(environment.release_flow.as_ref().unwrap()),
            "Release tag · v* · on main"
        );
        let manual = super::EnvironmentView {
            detection: None,
            ..environment.clone()
        };
        assert_eq!(provenance_line(&manual), "Configured manually");
        let bare = super::EnvironmentView {
            detection: None,
            release_flow: None,
            derived: true,
            ..environment
        };
        assert!(provenance_line(&bare).starts_with("Nothing detected yet"));
    }

    #[test]
    fn requirement_keys_prefills_an_edit_form() {
        let requirements = vec![
            EnvironmentRequirement {
                key: "smoke".into(),
                label: "smoke".into(),
            },
            EnvironmentRequirement {
                key: "health".into(),
                label: "Health check".into(),
            },
        ];
        assert_eq!(
            requirement_keys(&requirements),
            "smoke, health=Health check"
        );
    }

    #[test]
    fn a_blocker_line_pairs_the_problem_with_the_reason() {
        let blocker = EnvironmentBlocker {
            kind: "flag".into(),
            key: "new-checkout".into(),
            label: "Feature flag New checkout is off".into(),
            detail: "Turn it on.".into(),
        };
        assert_eq!(
            release_blocker_line(&blocker),
            "Feature flag · Feature flag New checkout is off — Turn it on."
        );
    }
}
