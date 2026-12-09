//! How a workstream is presented (`workstream-presentation.ts`): the state its
//! header and sidebar row show, its sidebar group, whether it is active or
//! needs the user, and whether the "This run stopped." banner shows.
//! `fixtures/presentation.json` holds inputs with the TypeScript answers, and
//! the tests below hold this port to them.

use crate::change_request::{change_request_readiness, ChangeRequestReadiness, ChangeRequestStatus};

#[crate::contract]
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
    Reported,
}

impl WorkstreamState {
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
            Self::Reported => "Findings reported",
        }
    }

    pub fn tone(self) -> PresentationTone {
        match self {
            Self::Archived | Self::NoBranch | Self::Queued | Self::Cancelled => PresentationTone::Faint,
            Self::Working | Self::NeedsYou | Self::Conflict | Self::CiRunning | Self::Blocked => PresentationTone::Amber,
            Self::RunFailed | Self::CiFailing => PresentationTone::Red,
            Self::Draft => PresentationTone::Normal,
            Self::ReadyToMerge | Self::Merged | Self::Reported => PresentationTone::Green,
            Self::InReview => PresentationTone::Accent,
        }
    }
}

#[crate::contract]
pub enum PresentationTone {
    Faint,
    Normal,
    Accent,
    Amber,
    Red,
    Green,
}

#[crate::contract]
pub enum SidebarGroup {
    Ready,
    NeedsAction,
    Running,
    Backlog,
    Queued,
    Archived,
}

/// The workstream statuses that are still in play: not finished, not backlog.
pub const ACTIVE_WORKSTREAM_STATUSES: &[&str] = &["queued", "running", "in_progress", "needs_action", "ready_for_review", "ready_to_merge"];

/// A CI reading of the branch, as the control plane last observed it.
#[crate::view]
pub struct CiObservation {
    /// `ok` when it was read; anything else says why it was not.
    pub state: String,
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub verified_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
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
    /// An investigation: it has no branch or change request, and finishes by reporting its findings.
    pub investigation: bool,
}

#[crate::view]
pub struct WorkstreamPresentation {
    pub state: WorkstreamState,
    pub label: String,
    pub tone: PresentationTone,
    pub group: SidebarGroup,
    pub active: bool,
    pub needs_action: bool,
    /// The "This run stopped." banner: the latest run failed or stalled.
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
        _ => SidebarGroup::NeedsAction,
    }
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoArchiveInput {
    pub status: String,
    pub archived: bool,
    /// Someone archived or restored it since it last finished (a merge or an
    /// integration after the decision makes it finished again).
    pub archive_decided: bool,
    pub live_run: bool,
    pub unpushed: bool,
    pub open_change: bool,
    pub change_closed: bool,
    /// The forge reports its change request merged: the work is finished
    /// even before the local mirror has caught up.
    pub change_merged: bool,
    pub attention_count: i64,
}

pub fn auto_archive_reason(input: &AutoArchiveInput) -> Option<&'static str> {
    if input.archived || input.archive_decided || input.live_run || input.unpushed {
        return None;
    }
    if input.status == "done" {
        return Some("finished: done");
    }
    if input.change_merged {
        return Some("finished: merged");
    }
    if input.open_change || input.attention_count > 0 {
        return None;
    }
    if input.status == "cancelled" {
        return Some("finished: cancelled");
    }
    if input.change_closed {
        return Some("finished: change closed");
    }
    if input.status == "failed" {
        return Some("finished: failed");
    }
    None
}

/// Whether a forge reading says the change request was merged.
pub fn change_merged(state: Option<&str>, merged: bool) -> bool {
    merged || state.is_some_and(|state| state.eq_ignore_ascii_case("merged"))
}

pub fn linked_change_flags(linked: bool, state: Option<&str>, merged: bool) -> (bool, bool) {
    if state.is_none() && !merged {
        return (linked, false);
    }
    if change_merged(state, merged) {
        return (false, false);
    }
    let state = state.unwrap_or("").to_ascii_lowercase();
    if state == "closed" || state == "locked" {
        return (false, true);
    }
    if linked || !state.is_empty() {
        (true, false)
    } else {
        (false, false)
    }
}

fn workstream_state(input: &PresentationInput) -> WorkstreamState {
    if input.archived {
        return WorkstreamState::Archived;
    }
    if input.investigation {
        match input.status.as_str() {
            "done" => return WorkstreamState::Reported,
            "queued" => return WorkstreamState::Queued,
            _ => {}
        }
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
        let archive = all["archive"].as_array().expect("archive");
        assert!(!archive.is_empty());
        for case in archive {
            let input: AutoArchiveInput = serde_json::from_value(case["input"].clone()).expect("input");
            let expected = case["expected"].as_str();
            assert_eq!(auto_archive_reason(&input), expected, "{}", case["name"]);
        }
    }

    #[test]
    fn every_state_parses_back() {
        for state in WorkstreamState::ALL {
            assert_eq!(WorkstreamState::parse(state.as_str()), Some(*state));
        }
    }
}
