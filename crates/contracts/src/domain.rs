//! The core domain vocabulary from `index.ts`: statuses, kinds and stages,
//! their labels, and the board's ordering rule.

use crate::{contract, view};

#[contract]
pub enum Risk {
    Low,
    Medium,
    High,
    Critical,
}

#[contract]
pub enum WorkstreamStatus {
    /// Conductor's backlog state: the branch exists, nothing has been changed yet.
    Backlog,
    Queued,
    /// Retired status from older imports; the projector normalises it to `running`.
    InProgress,
    Running,
    NeedsAction,
    ReadyForReview,
    ReadyToMerge,
    Done,
    Failed,
    Cancelled,
}

/// The planning-level state of a task: where it sits on the board, not the
/// progress of the workstreams that execute it.
#[contract]
pub enum ProjectTaskStatus {
    Backlog,
    Planned,
    InProgress,
    InReview,
    Done,
    Cancelled,
}

/// Board columns, in the order they are rendered.
pub const PROJECT_TASK_STATUSES: &[ProjectTaskStatus] = ProjectTaskStatus::ALL;

/// The two statuses a ticket may be created in.
#[contract]
pub enum InitialTaskStatus {
    Backlog,
    Planned,
}

/// A ticket's board identity: an ordinary feature, or the design loop for one.
#[contract]
pub enum ProjectTaskKind {
    Feature,
    Design,
}

pub const PROJECT_TASK_KINDS: &[ProjectTaskKind] = ProjectTaskKind::ALL;

impl ProjectTaskKind {
    pub fn label(self) -> &'static str {
        match self {
            ProjectTaskKind::Feature => "Feature",
            ProjectTaskKind::Design => "Design",
        }
    }
}

/// The lifecycle of a rough note.
#[contract]
pub enum ProjectNoteStatus {
    Raw,
    Shaping,
    Promoted,
    Archived,
    Dismissed,
}

pub const PROJECT_NOTE_STATUSES: &[ProjectNoteStatus] = ProjectNoteStatus::ALL;

impl ProjectNoteStatus {
    pub fn label(self) -> &'static str {
        match self {
            ProjectNoteStatus::Raw => "Raw",
            ProjectNoteStatus::Shaping => "Shaping",
            ProjectNoteStatus::Promoted => "Promoted",
            ProjectNoteStatus::Archived => "Archived",
            ProjectNoteStatus::Dismissed => "Dismissed",
        }
    }
}

/// The title and body limits shared by the editor, the commands and promotion.
pub const MAX_PROJECT_NOTE_TITLE: usize = 300;
pub const MAX_PROJECT_NOTE_BODY: usize = 30_000;
/// The list never carries a whole body; this is the plain-text excerpt bound.
pub const PROJECT_NOTE_EXCERPT_LENGTH: usize = 220;

/// The lifecycle of a globally captured note.
#[contract]
pub enum NoteCaptureStatus {
    Pending,
    Filed,
    NeedsProject,
    Failed,
}

pub const NOTE_CAPTURE_STATUSES: &[NoteCaptureStatus] = NoteCaptureStatus::ALL;

impl NoteCaptureStatus {
    pub fn label(self) -> &'static str {
        match self {
            NoteCaptureStatus::Pending => "Routing…",
            NoteCaptureStatus::Filed => "Filed",
            NoteCaptureStatus::NeedsProject => "Needs a project",
            NoteCaptureStatus::Failed => "Failed",
        }
    }
}

/// How a destination was chosen.
#[contract]
pub enum NoteRoutingBasis {
    Shorthand,
    Content,
    Manual,
}

#[view]
pub struct NoteRoutingInfo {
    pub basis: NoteRoutingBasis,
    /// 0–1. Shorthand/manual matches are decisive.
    pub confidence: f64,
    /// The `#token` that selected the project, when one was used.
    pub shorthand: Option<String>,
}

/// A possible destination offered when inference cannot confidently choose.
#[view]
pub struct NoteRouteCandidate {
    pub project_id: String,
    pub project_name: String,
    pub score: f64,
    pub reason: String,
}

/// An accepted note before or after it reaches a project.
#[view]
pub struct NoteCaptureView {
    pub id: String,
    pub title: String,
    pub body: String,
    pub excerpt: String,
    pub status: NoteCaptureStatus,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub project_note_id: Option<String>,
    pub routing: Option<NoteRoutingInfo>,
    pub candidates: Vec<NoteRouteCandidate>,
    pub reason: Option<String>,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub filed_at: Option<String>,
    pub acknowledged_at: Option<String>,
}

/// One recorded move of a note between projects.
#[view]
pub struct ProjectNoteTransfer {
    pub id: String,
    pub from_project_id: String,
    pub from_project_name: Option<String>,
    pub to_project_id: String,
    pub to_project_name: Option<String>,
    pub moved_at: String,
    pub moved_by: String,
    pub note_revision: i64,
}

/// The lifecycle stage of a project in the portfolio.
#[contract]
pub enum ProjectStage {
    Concept,
    Planning,
    Active,
    Maintenance,
    Paused,
    Archived,
}

/// Portfolio order: early ideas first, dormant projects last.
pub const PROJECT_STAGES: &[ProjectStage] = ProjectStage::ALL;

impl ProjectStage {
    pub fn label(self) -> &'static str {
        match self {
            ProjectStage::Concept => "Concept",
            ProjectStage::Planning => "Planning",
            ProjectStage::Active => "Active",
            ProjectStage::Maintenance => "Maintenance",
            ProjectStage::Paused => "Paused",
            ProjectStage::Archived => "Archived",
        }
    }
}

/// Move one id inside a complete ordered list, before or after a neighbour.
/// The browser's optimistic update and the server's validation share it.
pub fn reorder_project_task_ids(task_ids: &[String], moving_id: &str, before_id: Option<&str>, after_id: Option<&str>) -> Vec<String> {
    let mut rest: Vec<String> = task_ids.iter().filter(|id| *id != moving_id).cloned().collect();
    let mut index = rest.len();
    if let Some(before) = before_id.filter(|id| !id.is_empty()) {
        if let Some(at) = rest.iter().position(|id| id == before) {
            index = at;
        }
    } else if let Some(after) = after_id.filter(|id| !id.is_empty()) {
        if let Some(at) = rest.iter().position(|id| id == after) {
            index = at + 1;
        }
    }
    rest.insert(index, moving_id.to_string());
    rest
}

/// A tracker's id, as the plugin that provides it registers it (`linear`,
/// `github`, …). Trackers are plugins, so this is a validated string.
pub type ProjectIntegrationProvider = String;

/// `ProjectIntegrationProvider`'s schema.
pub fn project_integration_provider_schema() -> crate::schema::Schema {
    crate::schema::Schema::string().trim().regex(
        "^[a-z0-9][a-z0-9._-]{0,39}$",
        "",
        Some("A provider is lowercase letters, digits, dots, _ or -"),
    )
}

/// A provider-neutral assignee captured on a planning task.
#[view]
pub struct ProjectTaskAssignee {
    pub id: Option<String>,
    pub name: String,
    pub email: Option<String>,
}

/// Where the task's latest state came from.
#[contract]
pub enum ProjectTaskSource {
    Local,
    Linear,
    Github,
}

#[contract]
pub enum RunStatus {
    PendingApproval,
    Queued,
    Leased,
    Running,
    Completed,
    Failed,
    Cancelled,
    Stalled,
    Paused,
    /// An interruption was recorded and the same run will be leased again.
    Recovering,
}

#[contract]
pub enum Severity {
    Urgent,
    Normal,
    Low,
}

#[contract]
pub enum AttentionAction {
    Approve,
    Answer,
    Inspect,
    Retry,
    Merge,
    Discard,
    Push,
}

/// Where a workstream's branch lives: on its forge, or in the control plane's mirror.
#[contract]
pub enum WorkspaceMode {
    Mirror,
    Forge,
}

/// Why a forge refused a push: the branch moved, the credential, a GitHub
/// Actions workflow change without that scope, a branch rule or hook, or
/// anything else.
#[contract]
pub enum PushRefusalKind {
    BranchMoved,
    Credential,
    WorkflowScope,
    Rule,
    Other,
}

/// How a message sent while a turn is running is delivered: `queue` waits for
/// the turn to end; `steer` stops it and is delivered next.
#[contract]
pub enum ChatDeliveryMode {
    Queue,
    Steer,
}

/// Widgets a person can decide through `chat.decide`.
#[contract]
pub enum ChatDecisionWidget {
    #[contract(rename = "approval")]
    Approval,
    #[contract(rename = "planning.action")]
    PlanningAction,
    #[contract(rename = "planning.refinement")]
    PlanningRefinement,
    #[contract(rename = "design.gate")]
    DesignGate,
    #[contract(rename = "design.options")]
    DesignOptions,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn reorder_moves_before_or_after_a_neighbour() {
        let order = ids(&["a", "b", "c", "d"]);
        assert_eq!(reorder_project_task_ids(&order, "d", Some("b"), None), ids(&["a", "d", "b", "c"]));
        assert_eq!(reorder_project_task_ids(&order, "a", None, Some("c")), ids(&["b", "c", "a", "d"]));
        assert_eq!(reorder_project_task_ids(&order, "b", Some("zz"), None), ids(&["a", "c", "d", "b"]));
    }
}
