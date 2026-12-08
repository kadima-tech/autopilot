//! Where a workstream's branch stands, in one word: ready to merge, merge
//! conflicts, CI failing, no branch, and the states between. The selector
//! draws it as each row's leading glyph, and the header's next-step button
//! takes its colour (and, when CI fails, its action) from it, so the state
//! is said once, where it can be acted on.

use crate::actions::{ActionKind, PrimaryAction};
use crate::api::{ChangeRequest, Workstream};
use autopilot_contracts::views::WorkstreamKind;
use crate::present::{glyph, StateMark, Tone};
use autopilot_contracts::change_request::ChangeRequestStatus;
use autopilot_contracts::workstream_presentation::{workstream_presentation, PresentationInput, PresentationTone, WorkstreamPresentation};

/// The state the control plane decided (`workstreamPresentation`); the app adds only its glyph and buttons.
pub use autopilot_contracts::workstream_presentation::WorkstreamState as BranchState;

/// What marks an investigation wherever a workstream is listed or shown: it reports findings to the PM and has no branch or change request.
pub const INVESTIGATION_BADGE: &str = "Investigation · no PR";

/// The mark that says which step of the workflow a workstream is, wherever it
/// is listed or shown, or `None` for engineering, which looks as it always has.
pub fn kind_badge(ws: &Workstream) -> Option<&'static str> {
    match ws.kind() {
        WorkstreamKind::Work => None,
        WorkstreamKind::Investigation => Some(INVESTIGATION_BADGE),
        kind => Some(kind.label()),
    }
}

/// How the header names a hand-off, read from `ws`'s side: `incoming` for a
/// workstream that handed control to it (`previous`), else one it handed
/// control to (`next`).
pub fn link_label(relation: &str, incoming: bool) -> &'static str {
    match (relation, incoming) {
        ("continue", true) => "Continues",
        ("continue", false) => "Continued in",
        ("return", true) => "Returned by",
        ("return", false) => "Returned to",
        (_, true) => "From",
        (_, false) => "Then",
    }
}

/// The glyph for merge conflicts: two lines that do not meet.
pub const CONFLICT_GLYPH: &str = "≠";

/// How the workstream is shown: as the control plane sent it, else from the
/// same contract rules (a view from an older control plane, or the cache).
pub fn presentation(ws: &Workstream) -> WorkstreamPresentation {
    ws.presentation.clone().unwrap_or_else(|| {
        workstream_presentation(&PresentationInput {
            status: ws.status.clone(),
            archived: ws.archived,
            branch: ws.branch.clone(),
            pr_number: ws.pr_number,
            pr_url: ws.pr_url.clone(),
            change_request: ws.change_request.as_ref().map(contract_change),
            ci: ws.ci.clone(),
            attention_count: ws.attentions.len() as i64,
            latest_run_status: ws.latest_run.as_ref().map(|run| run.status.clone()),
            // Every read-only step reports rather than merges, as the control plane decides it.
            investigation: ws.kind().read_only(),
        })
    })
}

/// Where the workstream's branch stands.
pub fn branch_state(ws: &Workstream) -> BranchState {
    presentation(ws).state
}

fn contract_change(change: &ChangeRequest) -> ChangeRequestStatus {
    ChangeRequestStatus {
        provider: change.provider.clone(),
        number: change.number,
        url: change.url.clone(),
        state: String::new(),
        merged: change.merged,
        draft: Some(change.draft),
        mergeable: change.mergeable,
        mergeable_state: change.mergeable_state.clone(),
        head_branch: None,
        head_sha: change.head_sha.clone(),
        base_sha: None,
        merge_commit_sha: None,
    }
}

pub fn tone_of(tone: PresentationTone) -> Tone {
    match tone {
        PresentationTone::Faint => Tone::Faint,
        PresentationTone::Normal => Tone::Normal,
        PresentationTone::Accent => Tone::Accent,
        PresentationTone::Amber => Tone::Amber,
        PresentationTone::Red => Tone::Red,
        PresentationTone::Green => Tone::Green,
    }
}

/// The selector's glyph, the header's next-step button and its colour for a state.
pub trait BranchMarks {
    fn mark(self) -> StateMark;
    fn action(self, action: Option<PrimaryAction>) -> Option<PrimaryAction>;
    fn button_tone(self, kind: ActionKind) -> ButtonTone;
}

impl BranchMarks for BranchState {
    fn mark(self) -> StateMark {
        let glyph = match self {
            Self::Archived | Self::NoBranch | Self::Draft => glyph::NONE,
            Self::Queued | Self::Working | Self::CiRunning => glyph::ACTIVE,
            Self::NeedsYou | Self::RunFailed | Self::CiFailing => glyph::PROBLEM,
            Self::Cancelled | Self::Blocked => glyph::BLOCKED,
            Self::Conflict => CONFLICT_GLYPH,
            Self::ReadyToMerge => glyph::DONE,
            Self::InReview => glyph::REVIEW,
            Self::Merged | Self::Reported => "✓",
        };
        StateMark::new(glyph, self.label(), tone_of(self.tone()))
    }

    /// CI failing turns a merge into "view the failing runs", since merging
    /// over a red build is the forge's call, not the default.
    fn action(self, action: Option<PrimaryAction>) -> Option<PrimaryAction> {
        let label = self.label().to_owned();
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

    fn button_tone(self, kind: ActionKind) -> ButtonTone {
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
    use autopilot_contracts::workstream_presentation::{CiObservation, SidebarGroup};

    fn ws(status: &str) -> Workstream {
        Workstream { id: "ws1".into(), status: status.into(), branch: "agent/x".into(), pr_number: Some(4), ..Default::default() }
    }

    #[test]
    fn a_finished_investigation_reports_instead_of_merging() {
        let investigation = Workstream { id: "ws2".into(), status: "done".into(), kind: Some("investigation".into()), ..Default::default() };
        assert!(investigation.is_investigation());
        assert_eq!(branch_state(&investigation), BranchState::Reported);
        assert_eq!(branch_state(&investigation).label(), "Findings reported");
        let queued = Workstream { status: "queued".into(), ..investigation };
        assert_eq!(branch_state(&queued), BranchState::Queued, "an investigation has no branch to wait for");
    }

    #[test]
    fn every_step_but_engineering_is_marked() {
        let of = |kind: Option<&str>| kind_badge(&Workstream { kind: kind.map(str::to_owned), ..Default::default() });
        assert_eq!(of(None), None, "engineering looks as it always has");
        assert_eq!(of(Some("work")), None);
        assert_eq!(of(Some("investigation")), Some(INVESTIGATION_BADGE));
        assert_eq!(of(Some("discovery")), Some("Discovery"));
        assert_eq!(of(Some("review")), Some("Review"));
        assert_eq!(of(Some("debt")), Some("Tech debt"));
        let review = Workstream { status: "done".into(), kind: Some("review".into()), ..Default::default() };
        assert_eq!(branch_state(&review), BranchState::Reported, "a finished review reports, it has nothing to merge");
        assert_eq!((link_label("next", true), link_label("return", false), link_label("continue", true)), ("From", "Returned to", "Continues"));
    }

    #[test]
    fn the_control_planes_presentation_is_what_the_app_shows() {
        let mut sent = ws("ready_for_review");
        sent.presentation = Some(WorkstreamPresentation {
            state: BranchState::CiFailing,
            label: "CI failing".into(),
            tone: PresentationTone::Red,
            group: SidebarGroup::Ready,
            active: true,
            needs_action: false,
            stopped: false,
        });
        assert_eq!(branch_state(&sent), BranchState::CiFailing, "the app never re-derives what the server decided");
    }

    #[test]
    fn without_one_the_same_rules_decide_it_here() {
        let mut work = ws("ready_for_review");
        work.change_request = Some(ChangeRequest { provider: "github".into(), number: 4, mergeable: Some(true), mergeable_state: "clean".into(), ..Default::default() });
        work.ci = Some(CiObservation { state: "ok".into(), status: Some("failed".into()), conclusion: None, verified_at: None });
        assert_eq!(branch_state(&work), BranchState::CiFailing);
        assert_eq!(branch_state(&ws("running")), BranchState::Working);
        assert_eq!(branch_state(&ws("backlog")), BranchState::NoBranch);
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
        assert_eq!(BranchState::ReadyToMerge.button_tone(ActionKind::Merge), ButtonTone::Success);
        assert_eq!(BranchState::Conflict.button_tone(ActionKind::FixConflicts), ButtonTone::Warning);
        assert_eq!(BranchState::Working.button_tone(ActionKind::Cancel), ButtonTone::Danger);
        assert_eq!(BranchState::CiFailing.button_tone(ActionKind::ViewCi), ButtonTone::Danger);
    }
}
