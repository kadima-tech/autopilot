//! Environment inventory and guarded production releases; missing readings stay `unknown`, old ones `stale`.

use crate::{contract, view};

pub const ENVIRONMENT_NAME_MAX: usize = 80;
pub const ENVIRONMENT_URL_MAX: usize = 500;
pub const ENVIRONMENT_KEY_MAX: usize = 80;
pub const ENVIRONMENT_LABEL_MAX: usize = 120;
pub const ENVIRONMENT_REQUIREMENTS_MAX: usize = 20;
pub const ENVIRONMENT_VERSION_MAX: usize = 120;
pub const ENVIRONMENT_FLOW_VALUE_MAX: usize = 120;
/// How long a reading stays fresh before the surface calls it stale.
pub const ENVIRONMENT_STALE_AFTER_MS: f64 = 15.0 * 60.0 * 1000.0;

#[contract]
pub enum EnvironmentKind {
    Production,
    Staging,
    Preview,
    Development,
    Custom,
}

impl EnvironmentKind {
    pub fn label(self) -> &'static str {
        match self {
            EnvironmentKind::Production => "Production",
            EnvironmentKind::Staging => "Staging",
            EnvironmentKind::Preview => "Preview",
            EnvironmentKind::Development => "Development",
            EnvironmentKind::Custom => "Custom",
        }
    }
}

pub const ENVIRONMENT_KINDS: &[EnvironmentKind] = EnvironmentKind::ALL;

#[contract]
pub enum EnvironmentHealth {
    Healthy,
    Degraded,
    Down,
    Unknown,
}

impl EnvironmentHealth {
    pub fn label(self) -> &'static str {
        match self {
            EnvironmentHealth::Healthy => "Healthy",
            EnvironmentHealth::Degraded => "Degraded",
            EnvironmentHealth::Down => "Down",
            EnvironmentHealth::Unknown => "Unknown",
        }
    }
}

#[contract]
pub enum EnvironmentCheckState {
    Passed,
    Failed,
    Pending,
    Unknown,
}

impl EnvironmentCheckState {
    pub fn label(self) -> &'static str {
        match self {
            EnvironmentCheckState::Passed => "Passed",
            EnvironmentCheckState::Failed => "Failed",
            EnvironmentCheckState::Pending => "Pending",
            EnvironmentCheckState::Unknown => "Unknown",
        }
    }
}

/// Where the displayed state came from.
#[contract(rename_all = "kebab-case")]
pub enum EnvironmentStateSource {
    Provider,
    LastKnown,
    Unknown,
}

#[contract]
pub enum EnvironmentBlockerKind {
    State,
    Check,
    Flag,
    DependentFeature,
    Candidate,
    Release,
}

#[contract]
pub enum ReleaseStatus {
    Blocked,
    Running,
    Succeeded,
    Failed,
}

impl ReleaseStatus {
    pub fn label(self) -> &'static str {
        match self {
            ReleaseStatus::Blocked => "Blocked",
            ReleaseStatus::Running => "Releasing",
            ReleaseStatus::Succeeded => "Released",
            ReleaseStatus::Failed => "Failed",
        }
    }
}

/// Where an environment's deployed version and state are read from.
#[contract]
pub enum EnvironmentReadFrom {
    Deployment,
    Workflow,
    Tag,
    Branch,
}

impl EnvironmentReadFrom {
    pub fn label(self) -> &'static str {
        match self {
            EnvironmentReadFrom::Deployment => "Deployment records",
            EnvironmentReadFrom::Workflow => "CI workflow",
            EnvironmentReadFrom::Tag => "Release tag",
            EnvironmentReadFrom::Branch => "Branch head",
        }
    }
}

/// How a deployed version and state are read: the source plus what marks a release.
#[contract]
pub struct EnvironmentReleaseFlowInput {
    pub read_from: EnvironmentReadFrom,
    #[contract(trim, max = ENVIRONMENT_FLOW_VALUE_MAX, nullish)]
    pub branch: Option<String>,
    #[contract(trim, max = ENVIRONMENT_FLOW_VALUE_MAX, nullish)]
    pub tag: Option<String>,
    #[contract(trim, max = ENVIRONMENT_FLOW_VALUE_MAX, nullish)]
    pub workflow: Option<String>,
    #[contract(trim, max = ENVIRONMENT_FLOW_VALUE_MAX, nullish)]
    pub deployment: Option<String>,
}

#[view]
pub struct EnvironmentReleaseFlow {
    pub read_from: EnvironmentReadFrom,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub workflow: Option<String>,
    pub deployment: Option<String>,
}

#[contract]
pub enum EnvironmentConfidence {
    High,
    Medium,
    Low,
}

/// What automatic detection found for an environment, and why.
#[view]
pub struct EnvironmentDetection {
    pub confidence: EnvironmentConfidence,
    /// The strongest signal, in words: "GitHub deployments", "Release workflow".
    pub source: String,
    /// Every signal that supports the finding, one sentence each.
    pub evidence: Vec<String>,
    pub detected_at: String,
}

/// A check or flag an environment requires before a production release.
#[contract]
pub struct EnvironmentRequirement {
    #[contract(trim, min = 1, max = ENVIRONMENT_KEY_MAX)]
    pub key: String,
    #[contract(trim, min = 1, max = ENVIRONMENT_LABEL_MAX)]
    pub label: String,
}

#[view]
pub struct EnvironmentCheck {
    pub key: String,
    pub label: String,
    pub state: EnvironmentCheckState,
    pub detail: Option<String>,
}

#[view]
pub struct EnvironmentFlag {
    pub key: String,
    pub label: String,
    pub enabled: bool,
}

#[view]
pub struct EnvironmentStateView {
    pub health: EnvironmentHealth,
    pub version: Option<String>,
    pub commit: Option<String>,
    pub deployed_at: Option<String>,
    /// When the reading was taken; null when nothing has been read.
    pub checked_at: Option<String>,
    pub source: EnvironmentStateSource,
    pub stale: bool,
    pub detail: Option<String>,
    pub checks: Vec<EnvironmentCheck>,
    pub flags: Vec<EnvironmentFlag>,
}

#[view]
pub struct EnvironmentBlocker {
    pub kind: EnvironmentBlockerKind,
    /// Stable within one ledger: a check key, flag key, task id or state name.
    pub key: String,
    pub label: String,
    pub detail: String,
}

#[view]
pub struct EnvironmentView {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub kind: EnvironmentKind,
    pub url: Option<String>,
    /// The integration that reports state, or `none`.
    pub provider: String,
    pub protected: bool,
    /// True when the inventory was derived on first read instead of declared.
    pub derived: bool,
    /// The application (repository) this environment belongs to, when it has one.
    pub repository_id: Option<String>,
    pub repository_name: Option<String>,
    /// How its deployed version is read; null while nothing is detected or configured.
    pub release_flow: Option<EnvironmentReleaseFlow>,
    /// Set when the environment was found automatically rather than declared.
    pub detection: Option<EnvironmentDetection>,
    pub sort_order: i64,
    pub required_checks: Vec<EnvironmentRequirement>,
    pub required_flags: Vec<EnvironmentRequirement>,
    pub state: EnvironmentStateView,
    /// Empty for non-production environments; production lists what blocks a release.
    pub blockers: Vec<EnvironmentBlocker>,
    pub created_at: String,
    pub updated_at: String,
}

/// One change included in the production candidate.
#[view]
pub struct EnvironmentCandidateFeature {
    pub id: String,
    pub title: String,
    pub status: String,
}

#[contract]
pub enum ReleaseCandidateSource {
    Repository,
    Unknown,
}

#[view]
pub struct ReleaseCandidateView {
    /// A short commit/version label, e.g. `a1b2c3d`; null when nothing is ready.
    pub version: Option<String>,
    pub commit: Option<String>,
    pub source: ReleaseCandidateSource,
    pub detected_at: Option<String>,
    pub features: Vec<EnvironmentCandidateFeature>,
}

/// The deployment status read before or after, a pre-release check, or a runbook step.
#[contract]
pub enum ReleaseStepKind {
    Status,
    Check,
    Step,
}

impl ReleaseStepKind {
    pub fn label(self) -> &'static str {
        match self {
            ReleaseStepKind::Status => "Status",
            ReleaseStepKind::Check => "Check",
            ReleaseStepKind::Step => "Step",
        }
    }
}

#[contract]
pub enum ReleaseStepState {
    Passed,
    Failed,
    Skipped,
    Info,
}

impl ReleaseStepState {
    pub fn label(self) -> &'static str {
        match self {
            ReleaseStepState::Passed => "Passed",
            ReleaseStepState::Failed => "Failed",
            ReleaseStepState::Skipped => "Skipped",
            ReleaseStepState::Info => "Noted",
        }
    }
}

/// One entry of a release's record, in the order it happened.
#[view]
pub struct ReleaseStep {
    pub kind: ReleaseStepKind,
    pub name: String,
    pub state: ReleaseStepState,
    pub detail: Option<String>,
    pub at: String,
}

#[view]
pub struct ReleaseView {
    pub id: String,
    pub environment_id: String,
    pub environment_name: String,
    /// Empty until the release agent reports the version it released.
    pub version: String,
    pub commit: Option<String>,
    pub status: ReleaseStatus,
    pub triggered_by: String,
    pub message: String,
    pub blockers: Vec<EnvironmentBlocker>,
    /// The release agent's workstream, when an agent carried this release out.
    pub workstream_id: Option<String>,
    /// The status before, each check, each runbook step and the status after.
    pub steps: Vec<ReleaseStep>,
    /// The runbook step a failed release stopped at.
    pub failed_step: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

#[view]
pub struct EnvironmentLedger {
    pub project_id: String,
    pub environments: Vec<EnvironmentView>,
    /// The production environment, if the project declares one.
    pub production: Option<EnvironmentView>,
    pub candidate: ReleaseCandidateView,
    /// Newest first; blocked and failed attempts stay in the record.
    pub releases: Vec<ReleaseView>,
    /// Whether the project's playbook has a release runbook, which a release needs.
    pub runbook: bool,
}

/// `a1b2c3d` for a full sha, unchanged for an ordinary version string.
pub fn short_commit(commit: Option<&str>, length: usize) -> Option<String> {
    let value = crate::js::trim(commit?);
    if value.is_empty() {
        return None;
    }
    let sha = (7..=40).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit());
    Some(if sha { value[..length.min(value.len())].to_string() } else { value.to_string() })
}

pub fn environment_is_stale(checked_at: Option<&str>, now_ms: f64, stale_after_ms: f64) -> bool {
    let Some(checked_at) = checked_at.filter(|at| !at.is_empty()) else { return false };
    match crate::js::parse_date_ms(checked_at) {
        Some(at) => now_ms - at > stale_after_ms,
        None => true,
    }
}

/// Deployed identity first, health second; missing values are named.
pub fn environment_state_line(state: &EnvironmentStateView) -> String {
    let identity = short_commit(state.commit.as_deref(), 7)
        .or_else(|| state.version.clone())
        .unwrap_or_else(|| "No deployed version".to_string());
    let health = if state.source == EnvironmentStateSource::Unknown {
        "state unknown".to_string()
    } else {
        state.health.label().to_lowercase()
    };
    format!("{identity} · {health}")
}

/// A production candidate's identity, or the reason there is none.
pub fn candidate_label(candidate: &ReleaseCandidateView) -> String {
    candidate.version.clone().filter(|version| !version.is_empty()).unwrap_or_else(|| "No merged change is ready".to_string())
}

pub fn environment_blocker_line(blocker: &EnvironmentBlocker) -> String {
    format!("{}: {}", blocker.label, blocker.detail)
}

/// The short sentence under an environment's name.
pub fn environment_summary(environment: &EnvironmentView) -> String {
    let kind = environment.kind.label();
    if environment.state.source == EnvironmentStateSource::Unknown {
        return format!("{kind} · state unknown");
    }
    let line = environment_state_line(&environment.state);
    if environment.state.stale {
        format!("{kind} · {line} · stale")
    } else {
        format!("{kind} · {line}")
    }
}

/// One line for an entry of a release's record: `Check · Tests: Passed — 212 passed`.
pub fn release_step_line(step: &ReleaseStep) -> String {
    let head = format!("{} · {}: {}", step.kind.label(), step.name, step.state.label());
    match step.detail.as_deref().map(crate::js::trim).filter(|detail| !detail.is_empty()) {
        Some(detail) => format!("{head} — {detail}"),
        None => head,
    }
}

/// The confirmation a release needs before the server will send it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseConfirmationInput {
    pub environment_name: String,
    pub version: String,
    pub confirm_environment: String,
    pub confirm_version: String,
    pub confirmed: bool,
}

pub fn release_confirmation_issue(input: &ReleaseConfirmationInput) -> Option<String> {
    if !input.confirmed {
        return Some("Confirm the release before sending it.".to_string());
    }
    if crate::js::trim(&input.confirm_environment) != input.environment_name {
        return Some(format!("Type the environment name exactly ({}) to confirm.", input.environment_name));
    }
    if crate::js::trim(&input.confirm_version) != input.version {
        return Some(format!("Type the version exactly ({}) to confirm.", input.version));
    }
    None
}

pub fn release_blocked(blockers: &[EnvironmentBlocker]) -> bool {
    !blockers.is_empty()
}

/// Newest first, then by id so two releases in one millisecond stay stable.
pub fn sort_releases(releases: &mut [ReleaseView]) {
    releases.sort_by(|a, b| {
        if a.created_at == b.created_at {
            crate::js::locale_compare(&a.id, &b.id)
        } else {
            crate::js::locale_compare(&b.created_at, &a.created_at)
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_commits_cut_only_shas() {
        assert_eq!(short_commit(Some(" a1b2c3d4e5f6 "), 7).as_deref(), Some("a1b2c3d"));
        assert_eq!(short_commit(Some("v1.2.3"), 7).as_deref(), Some("v1.2.3"));
        assert_eq!(short_commit(Some("  "), 7), None);
    }

    #[test]
    fn a_release_step_reads_as_one_line() {
        let step = ReleaseStep {
            kind: ReleaseStepKind::Check,
            name: "Tests".into(),
            state: ReleaseStepState::Failed,
            detail: Some(" 2 failed in api/ ".into()),
            at: "2026-12-09T10:00:00Z".into(),
        };
        assert_eq!(release_step_line(&step), "Check · Tests: Failed — 2 failed in api/");
        assert_eq!(release_step_line(&ReleaseStep { detail: None, ..step }), "Check · Tests: Failed");
    }

    #[test]
    fn staleness_follows_the_reading_time() {
        let now = crate::js::parse_date_ms("2026-11-16T10:00:00Z").unwrap();
        assert!(!environment_is_stale(Some("2026-11-16T09:50:00Z"), now, ENVIRONMENT_STALE_AFTER_MS));
        assert!(environment_is_stale(Some("2026-11-16T09:40:00Z"), now, ENVIRONMENT_STALE_AFTER_MS));
        assert!(environment_is_stale(Some("garbage"), now, ENVIRONMENT_STALE_AFTER_MS));
        assert!(!environment_is_stale(None, now, ENVIRONMENT_STALE_AFTER_MS));
    }

    use serde_json::json;

    fn state(overrides: serde_json::Value) -> serde_json::Value {
        let mut value = json!({
            "health": "healthy", "version": "1.4.0", "commit": "a1b2c3d4e5f6a7b8", "deployedAt": "2026-11-13T10:00:00.000Z",
            "checkedAt": "2026-11-13T10:00:00.000Z", "source": "provider", "stale": false, "detail": null, "checks": [], "flags": []
        });
        value.as_object_mut().unwrap().extend(overrides.as_object().unwrap().clone());
        value
    }

    fn state_line(overrides: serde_json::Value) -> String {
        environment_state_line(&serde_json::from_value(state(overrides)).unwrap())
    }

    fn summary(state: serde_json::Value) -> String {
        let environment: EnvironmentView = serde_json::from_value(json!({
            "id": "env_p1_production", "projectId": "p1", "name": "Production", "kind": "production", "url": "https://example.test",
            "provider": "none", "protected": true, "derived": true, "repositoryId": null, "repositoryName": null, "releaseFlow": null,
            "detection": null, "sortOrder": 0, "requiredChecks": [], "requiredFlags": [], "state": state, "blockers": [],
            "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": "2026-11-01T00:00:00.000Z"
        }))
        .unwrap();
        environment_summary(&environment)
    }

    #[test]
    fn state_lines_and_summaries_name_identity_and_health_without_inventing_either() {
        assert_eq!(state_line(json!({})), "a1b2c3d · healthy");
        assert_eq!(state_line(json!({ "source": "unknown", "health": "unknown", "version": null, "commit": null })), "No deployed version · state unknown");
        assert_eq!(state_line(json!({ "health": "degraded", "commit": null })), "1.4.0 · degraded");
        assert_eq!(summary(state(json!({}))), "Production · a1b2c3d · healthy");
        assert_eq!(summary(state(json!({ "stale": true }))), "Production · a1b2c3d · healthy · stale");
        assert_eq!(summary(state(json!({ "source": "unknown", "health": "unknown" }))), "Production · state unknown");
    }

    #[test]
    fn candidates_and_blockers_read_as_one_line() {
        let candidate = |value| candidate_label(&serde_json::from_value(value).unwrap());
        assert_eq!(candidate(json!({ "version": "a1b2c3d", "commit": "a1b2c3d4e5f6", "source": "repository", "detectedAt": null, "features": [] })), "a1b2c3d");
        assert_eq!(candidate(json!({ "version": null, "commit": null, "source": "unknown", "detectedAt": null, "features": [] })), "No merged change is ready");
        let blocker: EnvironmentBlocker = serde_json::from_value(json!({
            "kind": "flag", "key": "new-checkout", "label": "Feature flag new-checkout is off", "detail": "Turn it on in the provider before releasing."
        }))
        .unwrap();
        assert_eq!(environment_blocker_line(&blocker), "Feature flag new-checkout is off: Turn it on in the provider before releasing.");
    }

    #[test]
    fn a_release_confirmation_names_the_environment_and_version_the_user_saw() {
        let base = ReleaseConfirmationInput {
            environment_name: "Production".into(),
            version: "a1b2c3d".into(),
            confirm_environment: "Production".into(),
            confirm_version: "a1b2c3d".into(),
            confirmed: true,
        };
        let issue = |change: &dyn Fn(&mut ReleaseConfirmationInput)| {
            let mut input = base.clone();
            change(&mut input);
            release_confirmation_issue(&input).map(|issue| issue.to_lowercase())
        };
        assert_eq!(issue(&|_| {}), None);
        assert!(issue(&|input| input.confirmed = false).unwrap().contains("confirm the release"));
        assert!(issue(&|input| input.confirm_environment = "production".into()).unwrap().contains("environment name"));
        // Surrounding whitespace is forgiven; a different name is not.
        assert_eq!(issue(&|input| input.confirm_environment = " Production ".into()), None);
        assert!(issue(&|input| input.confirm_environment = "Staging".into()).unwrap().contains("environment name"));
        assert!(issue(&|input| input.confirm_version = "v1.4.0".into()).unwrap().contains("version"));
    }

    #[test]
    fn releases_sort_newest_first_with_a_stable_tie_break() {
        let release = |id: &str, created_at: &str| -> ReleaseView {
            serde_json::from_value(json!({
                "id": id, "environmentId": "e", "environmentName": "Production", "version": "v", "commit": null, "status": "succeeded",
                "triggeredBy": "u", "message": "", "blockers": [], "steps": [], "createdAt": created_at, "finishedAt": null
            }))
            .unwrap()
        };
        let mut rows = vec![release("rel_b", "2026-11-13T10:00:00.000Z"), release("rel_a", "2026-11-13T10:00:00.000Z"), release("rel_c", "2026-11-13T11:00:00.000Z")];
        sort_releases(&mut rows);
        assert_eq!(rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["rel_c", "rel_a", "rel_b"]);
    }
}
