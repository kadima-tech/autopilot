//! Where a workstream's branch stands, in one word: ready to merge, merge
//! conflicts, CI failing, no branch, and the states between. The selector
//! draws it as each row's leading glyph, and the header's next-step button
//! takes its colour (and, when CI fails, its action) from it, so the state
//! is said once, where it can be acted on.

use crate::actions::{self, ActionKind, PrimaryAction, Readiness};
use crate::api::{ChangeRequest, Workstream};
use crate::ci::{CheckStatus, CiSummary};
use crate::present::{glyph, StateMark, Tone};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchState {
    Archived,
    /// Nothing to merge yet: no branch, or work that has not started.
    NoBranch,
    Queued,
    Working,
    /// The run is waiting on the user (an approval, a question).
    NeedsYou,
    RunFailed,
    Cancelled,
    /// The change cannot merge into its base without resolving conflicts.
    Conflict,
    CiFailing,
    CiRunning,
    Draft,
    /// The forge will not merge it yet (reviews, rules).
    Blocked,
    ReadyToMerge,
    /// Waiting for review, or for the forge to say whether it can merge.
    InReview,
    Merged,
}

/// The glyph for merge conflicts: two lines that do not meet.
pub const CONFLICT_GLYPH: &str = "≠";

impl BranchState {
    /// Decide the state from the workstream, the freshest read of its change
    /// request (the detail's own, else the list's), and its CI summary.
    pub fn of(ws: &Workstream, change: Option<&ChangeRequest>, ci: Option<&CiSummary>) -> Self {
        if ws.archived {
            return Self::Archived;
        }
        match ws.status.as_str() {
            "done" => return Self::Merged,
            "cancelled" => return Self::Cancelled,
            "failed" => return Self::RunFailed,
            "needs_action" => return Self::NeedsYou,
            "running" | "in_progress" => return Self::Working,
            _ => {}
        }
        if ws.branch.trim().is_empty() || ws.status == "backlog" {
            return Self::NoBranch;
        }
        if ws.status == "queued" {
            return Self::Queued;
        }
        let ci = ci
            .filter(|summary| summary.state == "ok")
            .and_then(|summary| summary.status.as_deref())
            .map(CheckStatus::parse);
        let change = actions::most_restrictive(change, ws.change_request.as_ref());
        let linked = ws.pr_number.is_some() || ws.pr_url.is_some();
        let readiness = actions::readiness(change);
        match readiness {
            Readiness::Merged => return Self::Merged,
            Readiness::Conflict => return Self::Conflict,
            _ => {}
        }
        if ci == Some(CheckStatus::Failed) {
            return Self::CiFailing;
        }
        if readiness == Readiness::Draft {
            return Self::Draft;
        }
        if matches!(ci, Some(CheckStatus::Running | CheckStatus::Pending)) {
            return Self::CiRunning;
        }
        match readiness {
            Readiness::Blocked => Self::Blocked,
            Readiness::Ready => Self::ReadyToMerge,
            // A branch merged locally, with no change request, is ready once the run says so.
            _ if !linked && ws.status == "ready_to_merge" => Self::ReadyToMerge,
            _ => Self::InReview,
        }
    }

    pub fn mark(self) -> StateMark {
        let (glyph, label, tone) = match self {
            Self::Archived => (glyph::NONE, "Archived", Tone::Faint),
            Self::NoBranch => (glyph::NONE, "No branch", Tone::Faint),
            Self::Queued => (glyph::ACTIVE, "Queued", Tone::Faint),
            Self::Working => (glyph::ACTIVE, "Working", Tone::Amber),
            Self::NeedsYou => (glyph::PROBLEM, "Needs you", Tone::Amber),
            Self::RunFailed => (glyph::PROBLEM, "Run failed", Tone::Red),
            Self::Cancelled => (glyph::BLOCKED, "Cancelled", Tone::Faint),
            Self::Conflict => (CONFLICT_GLYPH, "Merge conflicts", Tone::Amber),
            Self::CiFailing => (glyph::PROBLEM, "CI failing", Tone::Red),
            Self::CiRunning => (glyph::ACTIVE, "CI running", Tone::Amber),
            Self::Draft => (glyph::NONE, "Draft", Tone::Normal),
            Self::Blocked => (glyph::BLOCKED, "Blocked", Tone::Amber),
            Self::ReadyToMerge => (glyph::DONE, "Ready to merge", Tone::Green),
            Self::InReview => (glyph::REVIEW, "In review", Tone::Accent),
            Self::Merged => ("✓", "Merged", Tone::Green),
        };
        StateMark::new(glyph, label, tone)
    }

    /// The next step's button in this state: CI failing turns a merge into
    /// "view the failing runs", since merging over a red build is the
    /// forge's call, not the default.
    pub fn action(self, action: Option<PrimaryAction>) -> Option<PrimaryAction> {
        let label = self.mark().label;
        action.map(|action| match (self, action.kind) {
            (Self::CiFailing, ActionKind::Merge) => PrimaryAction {
                kind: ActionKind::ViewCi,
                label: "CI failing · View runs".to_owned(),
                disabled: false,
                title: Some("CI is failing on this branch. Open the CI tab to see which run and step failed.".to_owned()),
            },
            (_, _) => PrimaryAction {
                title: Some(match action.title.clone() {
                    Some(title) => format!("{label} · {title}"),
                    None => label,
                }),
                ..action
            },
        })
    }

    /// The colour the next-step button takes in this state.
    pub fn tone(self, kind: ActionKind) -> ButtonTone {
        match (self, kind) {
            (_, ActionKind::Cancel) => ButtonTone::Danger,
            (Self::ReadyToMerge | Self::Merged, _) => ButtonTone::Success,
            (Self::CiFailing | Self::RunFailed, _) => ButtonTone::Danger,
            (Self::Conflict | Self::CiRunning | Self::NeedsYou | Self::Blocked, _) => ButtonTone::Warning,
            (Self::Draft | Self::InReview, ActionKind::Merge) => ButtonTone::Plain,
            _ => ButtonTone::Primary,
        }
    }
}

/// A button colour, named by what the step means rather than by how it looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonTone {
    Plain,
    Primary,
    Success,
    Warning,
    Danger,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(status: &str) -> Workstream {
        Workstream {
            id: "ws1".into(),
            status: status.into(),
            branch: "agent/x".into(),
            pr_number: Some(4),
            ..Default::default()
        }
    }

    fn change(mergeable: Option<bool>, state: &str) -> ChangeRequest {
        ChangeRequest { provider: "github".into(), number: 4, mergeable, mergeable_state: state.into(), ..Default::default() }
    }

    fn ci(status: &str) -> CiSummary {
        CiSummary { state: "ok".into(), status: Some(status.into()), ..Default::default() }
    }

    #[test]
    fn work_that_has_not_started_has_no_branch() {
        assert_eq!(BranchState::of(&ws("backlog"), None, None), BranchState::NoBranch);
        let mut none = ws("ready_for_review");
        none.branch.clear();
        assert_eq!(BranchState::of(&none, None, None), BranchState::NoBranch);
        assert_eq!(BranchState::NoBranch.mark().tone, Tone::Faint);
    }

    #[test]
    fn conflicts_come_before_ci_and_ci_failing_before_ready() {
        let review = ws("ready_for_review");
        assert_eq!(BranchState::of(&review, Some(&change(Some(false), "dirty")), Some(&ci("failed"))), BranchState::Conflict);
        assert_eq!(BranchState::of(&review, Some(&change(Some(true), "clean")), Some(&ci("failed"))), BranchState::CiFailing);
        assert_eq!(BranchState::of(&review, Some(&change(Some(true), "clean")), Some(&ci("running"))), BranchState::CiRunning);
        assert_eq!(BranchState::of(&review, Some(&change(Some(true), "clean")), Some(&ci("passed"))), BranchState::ReadyToMerge);
        assert_eq!(BranchState::of(&review, None, None), BranchState::InReview);
    }

    #[test]
    fn a_ci_state_that_was_not_read_says_nothing_about_the_branch() {
        let unread = CiSummary { state: "connection_required".into(), ..Default::default() };
        assert_eq!(BranchState::of(&ws("ready_for_review"), Some(&change(Some(true), "clean")), Some(&unread)), BranchState::ReadyToMerge);
    }

    #[test]
    fn the_run_states_win_over_the_branch() {
        assert_eq!(BranchState::of(&ws("running"), None, Some(&ci("failed"))), BranchState::Working);
        assert_eq!(BranchState::of(&ws("needs_action"), None, None), BranchState::NeedsYou);
        assert_eq!(BranchState::of(&ws("done"), None, None), BranchState::Merged);
    }

    #[test]
    fn every_state_has_its_own_words() {
        assert_eq!(BranchState::Conflict.mark().label, "Merge conflicts");
        assert_eq!(BranchState::ReadyToMerge.mark().tone, Tone::Green);
        assert_eq!(BranchState::CiFailing.mark().tone, Tone::Red);
    }

    #[test]
    fn the_button_carries_the_state() {
        let merge = PrimaryAction { kind: ActionKind::Merge, label: "Merge pull request".into(), disabled: false, title: None };
        let red = BranchState::CiFailing.action(Some(merge.clone())).unwrap();
        assert_eq!((red.kind, red.label.as_str()), (ActionKind::ViewCi, "CI failing · View runs"));
        let green = BranchState::ReadyToMerge.action(Some(merge)).unwrap();
        assert_eq!(green.title.as_deref(), Some("Ready to merge"));
        assert_eq!(BranchState::ReadyToMerge.tone(ActionKind::Merge), ButtonTone::Success);
        assert_eq!(BranchState::Conflict.tone(ActionKind::FixConflicts), ButtonTone::Warning);
        assert_eq!(BranchState::Working.tone(ActionKind::Cancel), ButtonTone::Danger);
        assert_eq!(BranchState::CiFailing.tone(ActionKind::ViewCi), ButtonTone::Danger);
    }
}
