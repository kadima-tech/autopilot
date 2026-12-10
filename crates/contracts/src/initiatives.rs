//! Initiatives: the PM's living account of one outcome above its tickets.
//! A phase or an item is only checked off with evidence the control plane verifies.

use crate::{contract, view};

#[contract]
pub enum InitiativePhase {
    Implementation,
    Verification,
    Observation,
    Cleanup,
}

impl InitiativePhase {
    pub fn label(self) -> &'static str {
        match self {
            InitiativePhase::Implementation => "Implementation",
            InitiativePhase::Verification => "Verification",
            InitiativePhase::Observation => "Observation",
            InitiativePhase::Cleanup => "Cleanup",
        }
    }

    /// The status an initiative reads as while this phase is its first open one.
    pub fn status(self) -> InitiativeStatus {
        match self {
            InitiativePhase::Implementation => InitiativeStatus::InProgress,
            InitiativePhase::Verification => InitiativeStatus::NeedsCheck,
            InitiativePhase::Observation => InitiativeStatus::Watching,
            InitiativePhase::Cleanup => InitiativeStatus::NeedsCleanup,
        }
    }
}

pub const INITIATIVE_PHASES: &[InitiativePhase] = InitiativePhase::ALL;

/// `Ticket` and `FollowUp` link a planning ticket; their state is that ticket's status.
#[contract]
pub enum InitiativeItemKind {
    Ticket,
    FollowUp,
    Check,
    Watch,
    Flag,
    Cleanup,
}

impl InitiativeItemKind {
    pub fn label(self) -> &'static str {
        match self {
            InitiativeItemKind::Ticket => "Ticket",
            InitiativeItemKind::FollowUp => "Follow-up",
            InitiativeItemKind::Check => "Check",
            InitiativeItemKind::Watch => "Watch",
            InitiativeItemKind::Flag => "Flag",
            InitiativeItemKind::Cleanup => "Cleanup",
        }
    }

    /// The phase that cannot close while an item of this kind is open.
    pub fn phase(self) -> InitiativePhase {
        match self {
            InitiativeItemKind::Ticket => InitiativePhase::Implementation,
            InitiativeItemKind::Check => InitiativePhase::Verification,
            InitiativeItemKind::Watch => InitiativePhase::Observation,
            InitiativeItemKind::Flag | InitiativeItemKind::FollowUp | InitiativeItemKind::Cleanup => {
                InitiativePhase::Cleanup
            }
        }
    }
}

pub const INITIATIVE_ITEM_KINDS: &[InitiativeItemKind] = InitiativeItemKind::ALL;

/// The states an item can be set to directly; `done` needs `complete` and evidence.
#[contract]
pub enum InitiativeSettableState {
    Open,
    Watching,
    Active,
}

pub const INITIATIVE_SETTABLE_STATES: &[InitiativeSettableState] = InitiativeSettableState::ALL;

/// `User` is a person's own attributed confirmation; the PM cannot use it.
#[contract]
pub enum InitiativeEvidenceKind {
    Run,
    Pr,
    Check,
    Brief,
    Ticket,
    User,
}

pub const INITIATIVE_EVIDENCE_KINDS: &[InitiativeEvidenceKind] = InitiativeEvidenceKind::ALL;

#[contract]
pub enum InitiativeStatus {
    InProgress,
    NeedsCheck,
    Watching,
    NeedsCleanup,
    Ready,
    SignedOff,
}

impl InitiativeStatus {
    pub fn label(self) -> &'static str {
        match self {
            InitiativeStatus::InProgress => "In progress",
            InitiativeStatus::NeedsCheck => "Needs a check",
            InitiativeStatus::Watching => "Watching",
            InitiativeStatus::NeedsCleanup => "Needs cleanup",
            InitiativeStatus::Ready => "Ready for sign-off",
            InitiativeStatus::SignedOff => "Signed off",
        }
    }

    pub fn tone(self) -> InitiativeTone {
        match self {
            InitiativeStatus::NeedsCheck | InitiativeStatus::NeedsCleanup => InitiativeTone::Attention,
            InitiativeStatus::Ready | InitiativeStatus::SignedOff => InitiativeTone::Good,
            InitiativeStatus::InProgress | InitiativeStatus::Watching => InitiativeTone::Info,
        }
    }
}

pub const INITIATIVE_STATUSES: &[InitiativeStatus] = InitiativeStatus::ALL;

/// Colour family a client draws a state in: `attention` waits on someone, `good` is settled.
#[contract]
pub enum InitiativeTone {
    Info,
    Attention,
    Good,
}

/// `done` and `cancelled` are read from a linked ticket's status, never set: a cancelled ticket is closed without delivery.
#[contract]
pub enum InitiativeItemState {
    Open,
    Watching,
    Active,
    Done,
    Cancelled,
}

impl From<InitiativeSettableState> for InitiativeItemState {
    fn from(state: InitiativeSettableState) -> Self {
        match state {
            InitiativeSettableState::Open => InitiativeItemState::Open,
            InitiativeSettableState::Watching => InitiativeItemState::Watching,
            InitiativeSettableState::Active => InitiativeItemState::Active,
        }
    }
}

impl InitiativeItemState {
    pub fn label(self) -> &'static str {
        match self {
            InitiativeItemState::Open => "Open",
            InitiativeItemState::Watching => "Watching",
            InitiativeItemState::Active => "Active",
            InitiativeItemState::Done => "Done",
            InitiativeItemState::Cancelled => "Cancelled",
        }
    }

    pub fn tone(self) -> InitiativeTone {
        match self {
            InitiativeItemState::Open => InitiativeTone::Attention,
            InitiativeItemState::Done => InitiativeTone::Good,
            _ => InitiativeTone::Info,
        }
    }

    /// Done, or a linked ticket that was cancelled. Only done items prove anything.
    pub fn closed(self) -> bool {
        matches!(self, InitiativeItemState::Done | InitiativeItemState::Cancelled)
    }
}

/// Who made a change to an initiative: the PM agent or a person.
#[contract]
pub enum InitiativeActorKind {
    Pm,
    User,
}

/// Evidence as it was verified and stored.
#[view]
pub struct InitiativeEvidence {
    pub kind: InitiativeEvidenceKind,
    #[contract(rename = "ref")]
    pub reference: String,
    /// What a reader sees: the source and, after a dot, what it shows.
    pub label: String,
    pub note: String,
    pub url: Option<String>,
    pub verified_at: String,
    pub verified_by: String,
}

#[view]
pub struct InitiativeItemView {
    pub id: String,
    pub kind: InitiativeItemKind,
    pub kind_label: String,
    pub phase: InitiativePhase,
    pub title: String,
    pub owner: String,
    pub task_id: Option<String>,
    pub state: InitiativeItemState,
    /// For a linked ticket, its board status ("In review"); else the state.
    pub state_label: String,
    pub tone: InitiativeTone,
    pub evidence: Vec<InitiativeEvidence>,
}

#[view]
pub struct InitiativePhaseView {
    pub phase: InitiativePhase,
    pub label: String,
    pub required: bool,
    /// Completed with evidence, and none of its items has opened since.
    pub done: bool,
    pub evidence: Vec<InitiativeEvidence>,
    pub completed_at: Option<String>,
    pub completed_by: Option<String>,
    /// The items still keeping this phase open.
    pub open_items: Vec<String>,
}

#[view]
pub struct InitiativeEventView {
    pub id: String,
    pub actor_kind: InitiativeActorKind,
    pub actor_name: String,
    pub operation: String,
    pub summary: String,
    pub evidence: Vec<InitiativeEvidence>,
    pub at: String,
}

/// Who signed an initiative off, when, and with what note.
#[view]
pub struct InitiativeSignOffView {
    pub at: String,
    pub by: String,
    pub note: String,
}

/// An initiative as `GET /api/projects/:id/planning` returns it.
#[view]
pub struct InitiativeView {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub owner: String,
    pub status: InitiativeStatus,
    pub status_label: String,
    pub tone: InitiativeTone,
    /// One line on what is still open, for the row under the title.
    pub headline: String,
    pub open_items: usize,
    pub phases: Vec<InitiativePhaseView>,
    pub items: Vec<InitiativeItemView>,
    pub signed_off: Option<InitiativeSignOffView>,
    /// Every piece of evidence the completed phases and items rest on.
    pub proof: Vec<InitiativeEvidence>,
    /// The newest change, preferring one that linked evidence.
    pub latest: Option<InitiativeEventView>,
    pub events: Vec<InitiativeEventView>,
    pub revision: i64,
    pub updated_at: String,
}

pub const INITIATIVE_TITLE_MAX: usize = 160;
pub const INITIATIVE_SUMMARY_MAX: usize = 300;
pub const INITIATIVE_OWNER_MAX: usize = 80;
pub const INITIATIVE_ITEMS_MAX: usize = 40;
pub const INITIATIVE_EVIDENCE_MAX: usize = 10;
pub const INITIATIVE_NOTE_MAX: usize = 300;
pub const INITIATIVE_REASON_MAX: usize = 500;

/// `INITIATIVE_LIMITS`, the limits as one table.
pub fn initiative_limits() -> serde_json::Value {
    serde_json::json!({
        "title": INITIATIVE_TITLE_MAX,
        "summary": INITIATIVE_SUMMARY_MAX,
        "owner": INITIATIVE_OWNER_MAX,
        "items": INITIATIVE_ITEMS_MAX,
        "evidence": INITIATIVE_EVIDENCE_MAX,
        "note": INITIATIVE_NOTE_MAX,
        "reason": INITIATIVE_REASON_MAX,
    })
}

/// Implementation is always required; other phases once something in them is tracked or they were completed.
pub fn initiative_phase_required(phase: InitiativePhase, item_count: usize, completed: bool) -> bool {
    phase == InitiativePhase::Implementation || item_count > 0 || completed
}

/// One phase as `initiative_status` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseProgress {
    pub phase: InitiativePhase,
    pub done: bool,
    pub required: bool,
}

/// The status of an initiative from its phases in order; the first open required phase decides.
pub fn initiative_status(phases: &[PhaseProgress], signed_off: bool) -> InitiativeStatus {
    if signed_off {
        return InitiativeStatus::SignedOff;
    }
    INITIATIVE_PHASES
        .iter()
        .find(|phase| phases.iter().any(|entry| entry.phase == **phase && entry.required && !entry.done))
        .map_or(InitiativeStatus::Ready, |phase| phase.status())
}

#[contract]
pub struct InitiativeEvidenceInput {
    pub kind: InitiativeEvidenceKind,
    /// The run, workstream (pr, check, brief) or ticket id. For `user`, what was confirmed.
    #[contract(trim, min = 1, max = 120)]
    pub r#ref: String,
    #[contract(trim, max = 300, default)]
    pub note: String,
}

#[contract]
pub struct InitiativeItemInput {
    pub kind: InitiativeItemKind,
    #[contract(trim, max = 160)]
    pub title: Option<String>,
    #[contract(trim, max = 80)]
    pub owner: Option<String>,
    #[contract(trim, min = 1, max = 120)]
    pub task_id: Option<String>,
    pub state: Option<InitiativeSettableState>,
}

#[contract]
pub struct InitiativeCreate {
    #[contract(trim, min = 1, max = 160)]
    pub request_key: Option<String>,
    #[contract(trim, min = 1, max = 160)]
    pub title: String,
    #[contract(trim, max = 300, default)]
    pub summary: String,
    #[contract(trim, max = 80, default)]
    pub owner: String,
    #[contract(max = 40, default)]
    pub items: Vec<InitiativeItemInput>,
}

#[contract]
pub struct InitiativeUpdate {
    #[contract(trim, min = 1, max = 120)]
    pub initiative_id: String,
    #[contract(trim, min = 1, max = 160)]
    pub title: Option<String>,
    #[contract(trim, max = 300)]
    pub summary: Option<String>,
    #[contract(trim, max = 80)]
    pub owner: Option<String>,
}

#[contract]
pub struct InitiativeAddItem {
    #[contract(trim, min = 1, max = 120)]
    pub initiative_id: String,
    pub item: InitiativeItemInput,
}

#[contract]
pub struct InitiativeUpdateItem {
    #[contract(trim, min = 1, max = 120)]
    pub initiative_id: String,
    #[contract(trim, min = 1, max = 120)]
    pub item_id: String,
    #[contract(trim, min = 1, max = 160)]
    pub title: Option<String>,
    #[contract(trim, max = 80)]
    pub owner: Option<String>,
    pub state: Option<InitiativeSettableState>,
}

#[contract]
pub struct InitiativeRemoveItem {
    #[contract(trim, min = 1, max = 120)]
    pub initiative_id: String,
    #[contract(trim, min = 1, max = 120)]
    pub item_id: String,
    #[contract(trim, min(1, "Say why the item is removed"), max = 500)]
    pub reason: String,
}

#[contract]
pub struct InitiativeComplete {
    #[contract(trim, min = 1, max = 120)]
    pub initiative_id: String,
    #[contract(trim, min = 1, max = 120)]
    pub item_id: Option<String>,
    pub phase: Option<InitiativePhase>,
    #[contract(
        min(1, "Completing needs linked evidence: a run, PR, check, brief or ticket that shows it"),
        max = 10
    )]
    pub evidence: Vec<InitiativeEvidenceInput>,
}

#[contract]
pub struct InitiativeReopen {
    #[contract(trim, min = 1, max = 120)]
    pub initiative_id: String,
    #[contract(trim, min = 1, max = 120)]
    pub item_id: Option<String>,
    pub phase: Option<InitiativePhase>,
    #[contract(trim, min(1, "Say why it is reopened"), max = 500)]
    pub reason: String,
}

#[contract]
pub struct InitiativeSignOff {
    #[contract(trim, min = 1, max = 120)]
    pub initiative_id: String,
    #[contract(trim, max = 300, default)]
    pub note: String,
}

/// One change to an initiative: the PM's tool input and the user's command.
#[contract(tag = "operation")]
pub enum InitiativeOperation {
    #[contract(rename = "create")]
    Create(InitiativeCreate),
    #[contract(rename = "update")]
    Update(InitiativeUpdate),
    #[contract(rename = "add_item")]
    AddItem(InitiativeAddItem),
    #[contract(rename = "update_item")]
    UpdateItem(InitiativeUpdateItem),
    #[contract(rename = "remove_item")]
    RemoveItem(InitiativeRemoveItem),
    #[contract(rename = "complete")]
    Complete(InitiativeComplete),
    #[contract(rename = "reopen")]
    Reopen(InitiativeReopen),
    #[contract(rename = "sign_off")]
    SignOff(InitiativeSignOff),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phase(phase: InitiativePhase, done: bool, required: bool) -> PhaseProgress {
        PhaseProgress { phase, done, required }
    }

    #[test]
    fn the_first_open_required_phase_decides_the_status() {
        let phases = [
            phase(InitiativePhase::Implementation, true, true),
            phase(InitiativePhase::Verification, false, true),
            phase(InitiativePhase::Observation, false, true),
            phase(InitiativePhase::Cleanup, false, false),
        ];
        assert_eq!(initiative_status(&phases, false), InitiativeStatus::NeedsCheck);
        assert_eq!(initiative_status(&phases, true), InitiativeStatus::SignedOff);
        let done = [phase(InitiativePhase::Implementation, true, true), phase(InitiativePhase::Cleanup, false, false)];
        assert_eq!(initiative_status(&done, false), InitiativeStatus::Ready);
    }

    #[test]
    fn implementation_is_always_required() {
        assert!(initiative_phase_required(InitiativePhase::Implementation, 0, false));
        assert!(!initiative_phase_required(InitiativePhase::Cleanup, 0, false));
        assert!(initiative_phase_required(InitiativePhase::Cleanup, 1, false));
    }
}
