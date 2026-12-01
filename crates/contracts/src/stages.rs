//! A workstream's stages: the Discovery and Review steps either side of its
//! implementation, and the technical debt check after its merge, as `GET /api/workstreams/:id/stages` answers them.
//!
//! The route is the Rust server's own (`apps/server/src/routes/stages.rs`);
//! the TypeScript API has no twin, so this read model is Rust only. The
//! server words every state; the native Stages tab only lays it out.

use crate::{contract, view};

/// Which step of the work a stage is.
#[contract]
pub enum WorkStageKind {
    Discovery,
    Implementation,
    Review,
    /// The technical debt check that follows the merge.
    TechDebt,
}

/// Where a stage stands. `needs_you` means it stopped on a person's decision.
#[contract]
pub enum WorkStageState {
    Pending,
    Running,
    Complete,
    NeedsYou,
    Failed,
}

impl WorkStageState {
    /// The state in words, one wording for every place that shows it.
    pub const fn label(self) -> &'static str {
        match self {
            WorkStageState::Pending => "Pending",
            WorkStageState::Running => "Running",
            WorkStageState::Complete => "Complete",
            WorkStageState::NeedsYou => "Needs you",
            WorkStageState::Failed => "Failed",
        }
    }

    /// Whether the stage has started: running or concluded.
    pub const fn started(self) -> bool {
        !matches!(self, WorkStageState::Pending)
    }
}

/// One line of a stage's log.
#[view]
pub struct WorkStageEntry {
    pub at: Option<String>,
    pub text: String,
}

/// A titled list in a stage's report ("Risks", "Comments").
#[view]
pub struct WorkStageSection {
    pub title: String,
    pub items: Vec<String>,
}

/// A ticket a stage produced or points at. `id` is absent for a package
/// that is proposed and not yet a ticket.
#[view]
pub struct WorkStageTicket {
    pub id: Option<String>,
    pub title: String,
}

/// What a stage concluded, apart from any pull request: Discovery's findings,
/// the review's summary.
#[view]
pub struct WorkStageReport {
    /// "Findings", "Review summary", "Run summary".
    pub title: String,
    pub summary: String,
    pub sections: Vec<WorkStageSection>,
    /// "Resulting tickets · 2", when `tickets` is not empty.
    pub tickets_title: Option<String>,
    pub tickets: Vec<WorkStageTicket>,
    /// A closing line ("Reviewed PR #214 · ran the app").
    pub footnote: Option<String>,
}

#[view]
pub struct WorkStage {
    pub kind: WorkStageKind,
    /// "Discovery", "Implementation", "Review".
    pub title: String,
    pub state: WorkStageState,
    /// `state` in words ("Complete").
    pub state_label: String,
    /// What it concluded, as a heading ("Review passed").
    pub headline: String,
    /// The short line under the title in a list ("2 resulting tickets", "PR #214").
    pub detail: Option<String>,
    /// When it last changed.
    pub at: Option<String>,
    pub log: Vec<WorkStageEntry>,
    pub report: Option<WorkStageReport>,
}

/// Every stage the workstream has, in the order the work passes them.
#[view]
pub struct WorkStages {
    pub workstream_id: String,
    pub stages: Vec<WorkStage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stage_travels_in_the_shape_the_client_reads() {
        let stages = WorkStages {
            workstream_id: "ws_1".into(),
            stages: vec![WorkStage {
                kind: WorkStageKind::Review,
                title: "Review".into(),
                state: WorkStageState::NeedsYou,
                state_label: WorkStageState::NeedsYou.label().into(),
                headline: "Review passed".into(),
                detail: Some("PR #214".into()),
                at: None,
                log: vec![WorkStageEntry { at: None, text: "Review queued".into() }],
                report: None,
            }],
        };
        let wire = serde_json::to_value(&stages).unwrap();
        assert_eq!(wire["workstreamId"], "ws_1");
        assert_eq!(wire["stages"][0]["state"], "needs_you");
        assert_eq!(wire["stages"][0]["stateLabel"], "Needs you");
        assert_eq!(wire["stages"][0]["report"], serde_json::Value::Null);
        let back: WorkStages = serde_json::from_value(wire).unwrap();
        assert_eq!(back, stages);
        assert!(!WorkStageState::Pending.started());
        assert!(WorkStageState::Failed.started());
    }
}
