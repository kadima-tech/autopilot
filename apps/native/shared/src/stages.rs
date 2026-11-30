//! The workstream's Stages tab: Discovery and Review either side of the
//! implementation, read from `GET /api/workstreams/:id/stages`
//! (`autopilot_contracts::stages`). The server words every state; this
//! module only orders the stages for the tab, picks their tones and reads
//! them.

use crate::api::{encode, ApiClient, ApiResult};
use crate::present::{clock, Tone};
pub use autopilot_contracts::stages::{
    WorkStage, WorkStageEntry, WorkStageKind, WorkStageReport, WorkStageSection, WorkStageState, WorkStageTicket,
    WorkStages,
};

impl ApiClient {
    pub fn workstream_stages(&self, workstream_id: &str) -> ApiResult<WorkStages> {
        self.get_json(&format!("/api/workstreams/{}/stages", encode(workstream_id)))
    }
}

/// How the tab lays the stages out: the latest result first and largest,
/// then the stages before it, then those still to come. Indexes into the
/// stage list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagesLayout {
    pub latest: Option<usize>,
    pub earlier: Vec<usize>,
    pub next: Vec<usize>,
}

/// The latest stage that has started leads; with none started, the first.
pub fn layout(stages: &[WorkStage]) -> StagesLayout {
    let latest = stages.iter().rposition(|stage| stage.state.started()).or((!stages.is_empty()).then_some(0));
    let Some(latest) = latest else { return StagesLayout::default() };
    StagesLayout {
        latest: Some(latest),
        earlier: (0..latest).collect(),
        next: (latest + 1..stages.len()).collect(),
    }
}

/// The colour a state is marked in.
pub fn tone(state: WorkStageState) -> Tone {
    match state {
        WorkStageState::Pending => Tone::Faint,
        WorkStageState::Running => Tone::Accent,
        WorkStageState::Complete => Tone::Green,
        WorkStageState::NeedsYou => Tone::Amber,
        WorkStageState::Failed => Tone::Red,
    }
}

/// "Open Review log" on the latest result; a row's button says "Open log".
pub fn open_log_label(stage: &WorkStage) -> String {
    format!("Open {} log", stage.title)
}

/// The line under the latest result's heading: "PR #214 · 10:09".
pub fn latest_line(stage: &WorkStage) -> String {
    let time = stage.at.as_deref().map(clock).filter(|time| !time.is_empty());
    let parts: Vec<String> = stage.detail.iter().cloned().chain(time).collect();
    if parts.is_empty() {
        stage.state_label.clone()
    } else {
        parts.join(" · ")
    }
}

/// A log line's time, or nothing when the stage did not record one.
pub fn entry_time(entry: &WorkStageEntry) -> String {
    entry.at.as_deref().map(clock).unwrap_or_default()
}

/// The stage of `kind`, when the workstream has one.
pub fn find(stages: &[WorkStage], kind: WorkStageKind) -> Option<&WorkStage> {
    stages.iter().find(|stage| stage.kind == kind)
}

/// What the tab says with no stages read.
pub const LOADING: &str = "Reading the stages…";
pub const UNAVAILABLE: &str = "This control plane cannot list stages yet.";
pub const BACK: &str = "Back to Stages";
pub const EMPTY_LOG: &str = "Nothing has happened in this stage yet.";

/// The tab's words for a failed read: a control plane without the route
/// (the TypeScript API on its own answers 404) says so plainly.
pub fn read_problem(error: &crate::api::ApiError) -> String {
    match error {
        crate::api::ApiError::Status { status: 404, .. } => UNAVAILABLE.to_owned(),
        other => format!("Could not read the stages: {}", other.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(kind: WorkStageKind, state: WorkStageState) -> WorkStage {
        WorkStage {
            kind,
            title: format!("{kind:?}"),
            state,
            state_label: state.label().into(),
            headline: String::new(),
            detail: Some("PR #214".into()),
            at: None,
            log: Vec::new(),
            report: None,
        }
    }

    #[test]
    fn the_latest_started_stage_leads_with_earlier_ones_below_and_pending_ones_after() {
        use WorkStageKind::*;
        use WorkStageState::*;
        let stages = vec![stage(Discovery, Complete), stage(Implementation, Complete), stage(Review, Complete)];
        assert_eq!(layout(&stages), StagesLayout { latest: Some(2), earlier: vec![0, 1], next: vec![] });
        let stages = vec![stage(Discovery, Complete), stage(Implementation, Running), stage(Review, Pending)];
        assert_eq!(layout(&stages), StagesLayout { latest: Some(1), earlier: vec![0], next: vec![2] });
        let stages = vec![stage(Discovery, Pending), stage(Implementation, Pending)];
        assert_eq!(layout(&stages), StagesLayout { latest: Some(0), earlier: vec![], next: vec![1] });
        assert_eq!(layout(&[]), StagesLayout::default());
    }

    #[test]
    fn a_state_has_one_tone_and_the_latest_line_falls_back_to_the_state() {
        assert_eq!(tone(WorkStageState::NeedsYou), Tone::Amber);
        assert_eq!(tone(WorkStageState::Complete), Tone::Green);
        let mut review = stage(WorkStageKind::Review, WorkStageState::Complete);
        assert_eq!(latest_line(&review), "PR #214");
        assert_eq!(open_log_label(&review), "Open Review log");
        review.detail = None;
        assert_eq!(latest_line(&review), "Complete");
    }

    #[test]
    fn a_control_plane_without_the_route_is_named_as_such() {
        let missing = crate::api::ApiError::Status { status: 404, message: "Not found".into() };
        assert_eq!(read_problem(&missing), UNAVAILABLE);
    }
}
