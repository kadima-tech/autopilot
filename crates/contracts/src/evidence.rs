//! Live tiles in a conversation. A tile names a run or a CI check, and every read of the conversation says how that stands now.

use crate::views::WorkstreamAgent;
use crate::workstream_presentation::CiObservation;
use crate::{contract, view};

pub const EVIDENCE_EVENT: &str = "evidence.shown";
pub const MAX_EVIDENCE_TILES: usize = 6;

#[contract]
pub enum EvidenceKind {
    /// The workstream's latest run, or its workflow node's turn.
    Run,
    /// The CI of the workstream's branch.
    Ci,
}

#[contract]
pub struct EvidenceTile {
    pub kind: EvidenceKind,
    #[contract(trim, min = 1, max = 120)]
    pub workstream_id: String,
    /// `ci`: the one CI run to show, by its name. Without it the tile counts them all.
    #[contract(trim, min = 1, max = 200)]
    pub check: Option<String>,
    /// What it shows ("Staging tests"). Without it the tile has the workstream's title.
    #[contract(trim, min = 1, max = 80)]
    pub label: Option<String>,
}

/// The input of `autopilot planning evidence`.
#[contract]
pub struct PlanningEvidence {
    #[contract(min(1, "Name at least one run or CI check"), max = MAX_EVIDENCE_TILES)]
    pub tiles: Vec<EvidenceTile>,
}

/// How a workstream stands now, for a tile and for the card of the agent that was started on it.
#[view]
pub struct LiveWork {
    pub agent: WorkstreamAgent,
    /// The branch's CI as last observed; null before any read.
    pub ci: Option<CiObservation>,
    pub needs_action: bool,
}

#[view]
pub struct EvidenceTileView {
    pub tile: EvidenceTile,
    /// Null when the workstream is gone.
    pub work: Option<LiveWork>,
}
