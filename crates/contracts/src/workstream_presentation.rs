//! How a workstream is presented (`workstream-presentation.ts`): the state its
//! header and sidebar row show, its sidebar group, whether it is active or
//! needs the user, and whether the "This run stopped." banner shows.
//! `fixtures/presentation.json` holds inputs with the TypeScript answers, and
//! the tests below hold this port to them.

use serde::{Deserialize, Serialize};

use crate::change_request::{change_request_readiness, ChangeRequestReadiness, ChangeRequestStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkstreamState {
    Archived,
    NoBranch,
    Queued,
    Working,
    NeedsYou,
    RunFailed,
    Cancelled,
    Conflict,
    CiFailing,
    CiRunning,
    Draft,
    Blocked,
    ReadyToMerge,
    InReview,
    Merged,
}

impl WorkstreamState {
    pub const ALL: &'static [WorkstreamState] = &[
        Self::Archived,
        Self::NoBranch,
        Self::Queued,
        Self::Working,
        Self::NeedsYou,
        Self::RunFailed,
        Self::Cancelled,
        Self::Conflict,
        Self::CiFailing,
        Self::CiRunning,
        Self::Draft,
        Self::Blocked,
        Self::ReadyToMerge,
        Self::InReview,
        Self::Merged,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Archived => "archived",
            Self::NoBranch => "no_branch",
            Self::Queued => "queued",
            Self::Working => "working",
            Self::NeedsYou => "needs_you",
            Self::RunFailed => "run_failed",
            Self::Cancelled => "cancelled",
            Self::Conflict => "conflict",
            Self::CiFailing => "ci_failing",
            Self::CiRunning => "ci_running",
            Self::Draft => "draft",
            Self::Blocked => "blocked",
            Self::ReadyToMerge => "ready_to_merge",
            Self::InReview => "in_review",
            Self::Merged => "merged",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|state| state.as_str() == value)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Archived => "Archived",
            Self::NoBranch => "No branch",
            Self::Queued => "Queued",
            Self::Working => "Working",
            Self::NeedsYou => "Needs you",
            Self::RunFailed => "Run failed",
            Self::Cancelled => "Cancelled",
            Self::Conflict => "Merge conflicts",
            Self::CiFailing => "CI failing",
            Self::CiRunning => "CI running",
            Self::Draft => "Draft",
            Self::Blocked => "Blocked",
            Self::ReadyToMerge => "Ready to merge",
            Self::InReview => "In review",
            Self::Merged => "Merged",
        }
    }

    pub fn tone(self) -> PresentationTone {
        match self {
            Self::Archived | Self::NoBranch | Self::Queued | Self::Cancelled => PresentationTone::Faint,
            Self::Working | Self::NeedsYou | Self::Conflict | Self::CiRunning | Self::Blocked => PresentationTone::Amber,
            Self::RunFailed | Self::CiFailing => PresentationTone::Red,
            Self::Draft => PresentationTone::Normal,
            Self::ReadyToMerge | Self::Merged => PresentationTone::Green,
            Self::InReview => PresentationTone::Accent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentationTone {
    Faint,
    Normal,
    Accent,
    Amber,
    Red,
    Green,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarGroup {
    Ready,
    NeedsAction,
    Running,
    Backlog,
    Queued,
    Recent,
    Archived,
}

impl SidebarGroup {
    /// Top to bottom.
    pub const ALL: &'static [SidebarGroup] = &[Self::Ready, Self::NeedsAction, Self::Running, Self::Backlog, Self::Queued, Self::Recent, Self::Archived];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::NeedsAction => "needs_action",
            Self::Running => "running",
            Self::Backlog => "backlog",
            Self::Queued => "queued",
            Self::Recent => "recent",
            Self::Archived => "archived",
        }
    }
}

/// The workstream statuses that are still in play: not finished, not backlog.
pub const ACTIVE_WORKSTREAM_STATUSES: &[&str] = &["queued", "running", "needs_action", "ready_for_review", "ready_to_merge"];

/// A CI reading of the branch, as the control plane last observed it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CiObservation {
    pub state: String,
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub verified_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresentationInput {
    pub status: String,
    pub archived: bool,
    pub branch: String,
    pub pr_number: Option<i64>,
    pub pr_url: Option<String>,
    pub change_request: Option<ChangeRequestStatus>,
    pub ci: Option<CiObservation>,
    pub attention_count: i64,
    pub latest_run_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkstreamPresentation {
    pub state: WorkstreamState,
    pub label: String,
    pub tone: PresentationTone,
    pub group: SidebarGroup,
    pub active: bool,
    pub needs_action: bool,
    pub stopped: bool,
}

pub fn workstream_active(status: &str, archived: bool) -> bool {
    !archived && ACTIVE_WORKSTREAM_STATUSES.contains(&status)
}

pub fn workstream_needs_action(status: &str, archived: bool, attention_count: i64) -> bool {
    !archived && (status == "needs_action" || attention_count > 0)
}

fn sidebar_group(input: &PresentationInput) -> SidebarGroup {
    if input.archived {
        return SidebarGroup::Archived;
    }
    match input.status.as_str() {
        "ready_for_review" | "ready_to_merge" => SidebarGroup::Ready,
        "running" | "in_progress" => SidebarGroup::Running,
        "backlog" => SidebarGroup::Backlog,
        "queued" => SidebarGroup::Queued,
        "done" | "cancelled" | "failed" => SidebarGroup::Recent,
        _ => SidebarGroup::NeedsAction,
    }
}

fn workstream_state(input: &PresentationInput) -> WorkstreamState {
    if input.archived {
        return WorkstreamState::Archived;
    }
    match input.status.as_str() {
        "done" => return WorkstreamState::Merged,
        "cancelled" => return WorkstreamState::Cancelled,
        "failed" => return WorkstreamState::RunFailed,
        "needs_action" => return WorkstreamState::NeedsYou,
        "running" | "in_progress" => return WorkstreamState::Working,
        _ => {}
    }
    if input.branch.trim().is_empty() || input.status == "backlog" {
        return WorkstreamState::NoBranch;
    }
    if input.status == "queued" {
        return WorkstreamState::Queued;
    }
    let ci = input.ci.as_ref().filter(|ci| ci.state == "ok").and_then(|ci| ci.status.as_deref());
    let readiness = change_request_readiness(input.change_request.as_ref());
    if readiness == ChangeRequestReadiness::Merged {
        return WorkstreamState::Merged;
    }
    if readiness == ChangeRequestReadiness::Conflict {
        return WorkstreamState::Conflict;
    }
    if ci == Some("failed") {
        return WorkstreamState::CiFailing;
    }
    if readiness == ChangeRequestReadiness::Draft {
        return WorkstreamState::Draft;
    }
    if matches!(ci, Some("running" | "pending")) {
        return WorkstreamState::CiRunning;
    }
    match readiness {
        ChangeRequestReadiness::Blocked => WorkstreamState::Blocked,
        ChangeRequestReadiness::Ready => WorkstreamState::ReadyToMerge,
        // A branch merged locally, with no change request, is ready once the run says so.
        _ if input.pr_number.is_none() && input.pr_url.is_none() && input.status == "ready_to_merge" => WorkstreamState::ReadyToMerge,
        _ => WorkstreamState::InReview,
    }
}

pub fn workstream_presentation(input: &PresentationInput) -> WorkstreamPresentation {
    let state = workstream_state(input);
    WorkstreamPresentation {
        state,
        label: state.label().to_owned(),
        tone: state.tone(),
        group: sidebar_group(input),
        active: workstream_active(&input.status, input.archived),
        needs_action: workstream_needs_action(&input.status, input.archived, input.attention_count),
        stopped: !input.archived && matches!(input.latest_run_status.as_deref(), Some("failed" | "stalled")),
    }
}

/// `WORKSTREAM_STATE_LABELS`, for the constants fixture.
pub fn workstream_state_labels() -> serde_json::Value {
    serde_json::Value::Object(
        WorkstreamState::ALL
            .iter()
            .map(|state| (state.as_str().to_owned(), serde_json::json!({ "label": state.label(), "tone": state.tone() })))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../../../packages/contracts/src/fixtures/presentation.json");

    #[test]
    fn presentation_matches_typescript() {
        let all: Value = serde_json::from_str(VECTORS).expect("presentation.json parses");
        let cases = all["cases"].as_array().expect("cases");
        assert!(!cases.is_empty());
        for case in cases {
            let input: PresentationInput = serde_json::from_value(case["input"].clone()).expect("input");
            let expected: WorkstreamPresentation = serde_json::from_value(case["expected"].clone()).expect("expected");
            assert_eq!(workstream_presentation(&input), expected, "{}", case["name"]);
        }
    }

    #[test]
    fn every_state_parses_back() {
        for state in WorkstreamState::ALL {
            assert_eq!(WorkstreamState::parse(state.as_str()), Some(*state));
        }
    }
}
