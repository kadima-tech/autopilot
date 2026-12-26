use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::attachments::{AttachmentRef, ImageOutput};
use crate::change_request::ChangeRequestStatus;
use crate::workstream_presentation::{CiObservation, WorkstreamPresentation};
use crate::credential_broker::{BillingMode, BillingSource};
use crate::design_review::{DesignGate, DesignIntent, DesignOutputMode, DesignReviewStatus, DesignStage};
use crate::events::{Diffstat, DiscoveryDecisionKind};
use crate::domain::{
    NoteRoutingInfo, ProjectIntegrationProvider, ProjectNoteStatus, ProjectNoteTransfer, ProjectStage, ProjectTaskAssignee,
    ProjectTaskKind, ProjectTaskStatus, RunStatus, WorkstreamStatus,
};
use crate::harness::normalize_harness_model;
use crate::harness_settings::{HarnessSettingKey, HarnessSettingSource, HarnessSettings};
use crate::needs::PlacementView;
use crate::run_steps::RunStep;
use crate::project_vault::RepositoryLocalSource;
use crate::runtime_identity::RuntimeApprovalState;
use crate::tool_approval::ToolApprovalRuleSource;
use crate::tools::ToolScopeKind;
use crate::visual_evidence::VisualEvidence;
use crate::workspace::{PluginProvides, PluginServerStatus};
use crate::view;

#[crate::contract]
pub enum AttentionKind {
    Approval,
    Failure,
    Review,
    Clarification,
}

#[view]
pub struct AttentionItem {
    pub id: String,
    pub workstream_id: String,
    pub dedupe_key: String,
    pub kind: AttentionKind,
    pub severity: crate::domain::Severity,
    pub title: String,
    pub detail: String,
    pub action: crate::domain::AttentionAction,
    #[contract(optional)]
    pub approval_id: Option<String>,
    /// The approval's own action (`tool` before a tool call).
    #[contract(optional)]
    pub approval_action: Option<String>,
    /// For a tool call, the rule "Always allow" would remember.
    #[contract(optional)]
    pub approval_rule: Option<String>,
    /// True while the project manager may still resolve this failure, so it does not wait for the user yet.
    #[contract(optional)]
    pub with_project_manager: Option<bool>,
    pub created_at: String,
}

#[crate::contract]
pub enum RunUsageSource {
    Harness,
    Platform,
    Unavailable,
}

/// What one run consumed. Null means "not measured", never zero.
#[view]
pub struct RunUsage {
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<f64>,
    /// `harness` reported the numbers, `platform` only measured the duration.
    pub source: RunUsageSource,
    /// Which numbers are missing and why, when the harness said.
    pub detail: Option<String>,
    pub recorded_at: Option<String>,
}

/// The partial reading a worker sends with a completed lease.
#[view]
#[derive(Default)]
pub struct ReportedRunUsage {
    #[contract(optional)]
    pub input_tokens: Option<Option<f64>>,
    #[contract(optional)]
    pub output_tokens: Option<Option<f64>>,
    #[contract(optional)]
    pub cost_usd: Option<Option<f64>>,
    #[contract(optional)]
    pub duration_ms: Option<Option<f64>>,
    #[contract(optional)]
    pub detail: Option<Option<String>>,
}

#[crate::contract]
pub enum UsagePeriod {
    Session,
    Week,
    Month,
    All,
}

/// A sum over a set of runs; null means no run reported that value.
#[view]
pub struct UsageTotals {
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<f64>,
    pub runs: i64,
    /// Runs with at least one harness-reported token/cost value.
    pub measured_runs: i64,
    /// Runs that recorded no token or cost value at all.
    pub unavailable_runs: i64,
}

/// One run in a usage report, attributed to its project and task.
#[view]
pub struct UsageRunRow {
    pub run_id: String,
    pub task_id: String,
    pub workstream_id: String,
    pub title: String,
    pub harness: String,
    pub model: Option<String>,
    pub status: RunStatus,
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<f64>,
    pub source: RunUsageSource,
    pub detail: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

/// Usage aggregated for one task (all its runs in the period).
#[view]
pub struct UsageTaskRow {
    pub task_id: String,
    pub workstream_id: String,
    pub title: String,
    pub harness: String,
    pub model: Option<String>,
    pub runs: i64,
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<f64>,
    pub unavailable_runs: i64,
    pub last_run_at: Option<String>,
}

/// Usage aggregated for one harness/model pair.
#[view]
pub struct UsageHarnessRow {
    pub harness: String,
    pub model: Option<String>,
    pub runs: i64,
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<f64>,
    pub unavailable_runs: i64,
}

/// The recorded consumption for one project (or all) over a period.
#[view]
pub struct UsageReport {
    pub project_id: Option<String>,
    pub since: Option<String>,
    pub until: String,
    pub totals: UsageTotals,
    pub runs: Vec<UsageRunRow>,
    pub by_task: Vec<UsageTaskRow>,
    pub by_harness: Vec<UsageHarnessRow>,
    /// Newest recorded reading in the report; null when nothing was recorded.
    pub updated_at: Option<String>,
}

/// How a run paid, recorded before the harness started.
#[view]
pub struct RunBilling {
    pub mode: BillingMode,
    pub label: String,
    pub source: BillingSource,
}

#[view]
pub struct RunView {
    pub id: String,
    pub task_id: String,
    pub workstream_id: String,
    pub attempt: i64,
    pub status: RunStatus,
    pub adapter: String,
    pub model: Option<String>,
    /// The harness instance the run used; null is the ambient config.
    pub profile_id: Option<String>,
    pub runtime_id: Option<String>,
    pub branch: Option<String>,
    /// The exact base commit this run started from; see `RunView.baseSha`.
    #[contract(nullable, default)]
    pub base_sha: Option<String>,
    pub worktree_path: Option<String>,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub created_at: String,
    /// Null for a run created before billing was explicit.
    pub billing: Option<RunBilling>,
    /// Null for a run recorded before usage tracking existed.
    pub usage: Option<RunUsage>,
    /// The plan the run declared; absent when it declared none. A run that is over has no running step.
    #[contract(optional)]
    pub steps: Option<Vec<RunStep>>,
    /// What a queued run waits for before a computer can run it; absent when it waits for none.
    #[contract(optional)]
    pub waiting: Option<String>,
}

#[crate::contract]
pub enum TerminalStatus {
    Running,
    Exited,
}

/// One shell attached to a workstream's checkout.
#[view]
pub struct TerminalView {
    pub id: String,
    /// Empty for a shell in a repository's main-branch checkout.
    pub workstream_id: String,
    /// The repository whose main-branch checkout the shell works in.
    pub repository_id: Option<String>,
    pub name: String,
    pub cwd: String,
    pub shell: String,
    pub status: TerminalStatus,
    pub exit_code: Option<i64>,
    pub cols: i64,
    pub rows: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[view]
#[derive(Default)]
pub struct WorkstreamStats {
    pub files_changed: i64,
    pub additions: i64,
    pub deletions: i64,
    pub commits: i64,
    pub tests_passed: i64,
    pub tests_failed: i64,
    pub steps_done: i64,
    pub steps_total: i64,
}

#[crate::contract]
pub enum ImportSource {
    Conductor,
}

/// What a workstream is for, which is also its workflow step: `work` ends in a change request; `investigation`,
/// `discovery`, `review`, `debt` and `background` only read. Steps chain via [`WorkstreamLinkRelation`].
#[crate::contract(derive(Default))]
pub enum WorkstreamKind {
    #[default]
    Work,
    Investigation,
    Discovery,
    Review,
    Debt,
    Release,
    Background,
}

impl WorkstreamKind {
    pub fn from_capability(capability: &str) -> Option<Self> {
        match capability {
            "discovery" => Some(WorkstreamKind::Discovery),
            "review" => Some(WorkstreamKind::Review),
            "debt.post_merge" | "debt.scan" => Some(WorkstreamKind::Debt),
            _ => None,
        }
    }

    pub fn of_node_turn(capability: Option<&str>) -> Self {
        capability.and_then(WorkstreamKind::from_capability).unwrap_or(WorkstreamKind::Background)
    }

    pub fn from_stored(value: Option<&str>) -> Self {
        value.and_then(WorkstreamKind::from_wire).unwrap_or_default()
    }

    pub const fn label(self) -> &'static str {
        match self {
            WorkstreamKind::Work => "Engineering",
            WorkstreamKind::Investigation => "Investigation",
            WorkstreamKind::Discovery => "Discovery",
            WorkstreamKind::Review => "Review",
            WorkstreamKind::Debt => "Tech debt",
            WorkstreamKind::Release => "Release",
            WorkstreamKind::Background => "Background agent",
        }
    }

    pub const fn read_only(self) -> bool {
        !matches!(self, WorkstreamKind::Work)
    }
}

/// `next` follows the workflow forward; `continue` carries the same step on in a new workstream; `return` hands control back to an earlier step.
#[crate::contract]
pub enum WorkstreamLinkRelation {
    Next,
    Continue,
    Return,
}

/// One end of a link, as the workstream on the other side reads it.
#[view]
pub struct WorkstreamLink {
    pub workstream_id: String,
    pub relation: WorkstreamLinkRelation,
}

#[view]
pub struct WorkstreamView {
    pub id: String,
    pub project_id: String,
    /// Planning task this workstream was spawned from, when any.
    #[contract(optional)]
    pub project_task_id: Option<Option<String>>,
    pub title: String,
    pub objective: String,
    pub status: WorkstreamStatus,
    pub branch: String,
    pub base_branch: String,
    /// The workflow step this workstream is. `work` is engineering and ends in a change request;
    /// `investigation` reads and reports findings to the PM that started it (no branch, checkout or
    /// change request); `discovery`, `review` and `debt` are a workflow node turn's own workstream
    /// and only read. Absent from an older control plane means `work`.
    #[contract(default)]
    pub kind: WorkstreamKind,
    pub repo_id: Option<String>,
    /// Repository name inside the project, when the workstream is linked.
    #[contract(optional)]
    pub repo_name: Option<Option<String>>,
    /// Remote URL of the linked repository, when known.
    #[contract(optional)]
    pub repo_url: Option<Option<String>>,
    /// Provider that owns the linked repository, when known.
    #[contract(optional)]
    pub repo_provider: Option<Option<String>>,
    /// Where the workstream came from, when it was imported rather than created here.
    pub source: Option<ImportSource>,
    /// Harness and model recorded by the source tool for an imported session. Autopilot has no run
    /// for this workstream yet, so `latestRun` is null; this is what lets the UI show how the
    /// branch was produced and lets the next turn continue with the same harness and model.
    #[contract(optional)]
    pub imported_session: Option<Option<ConductorSessionSummary>>,
    pub created_at: String,
    pub updated_at: String,
    /// Seq of the last event the projection folded in; never lower for a newer projection.
    #[contract(default)]
    pub version: i64,
    pub pr_url: Option<String>,
    pub pr_number: Option<i64>,
    pub pr_provider: Option<String>,
    /// Last known provider state; null means nothing has been read, never "mergeable".
    #[contract(optional)]
    pub change_request: Option<Option<ChangeRequestStatus>>,
    /// The branch's CI as last observed; null when nothing was read.
    #[contract(optional)]
    pub ci: Option<Option<CiObservation>>,
    /// Hidden from the normal lists, but kept so it can be restored.
    pub archived: bool,
    pub latest_run: Option<RunView>,
    pub run_count: i64,
    pub attentions: Vec<AttentionItem>,
    pub stats: WorkstreamStats,
    /// How clients show it; absent from an older control plane.
    #[contract(optional)]
    pub presentation: Option<WorkstreamPresentation>,
    /// The workstreams that handed control to this one, oldest first.
    #[contract(default)]
    pub previous: Vec<WorkstreamLink>,
    /// The workstreams this one handed control to, oldest first.
    #[contract(default)]
    pub next: Vec<WorkstreamLink>,
    /// Who handed this work over; absent for work nobody delegated. A review or another step has the parent of the work it judges.
    #[contract(optional)]
    pub parent: Option<crate::pending::WorkstreamParent>,
    /// The plan of the newest run that declared one; absent when none did.
    #[contract(optional)]
    pub steps: Option<Vec<RunStep>>,
    /// The step the latest run is on now; absent when it names none.
    #[contract(optional)]
    pub live_step: Option<RunStep>,
}

/// One agent of a workstream's group: every workstream its links reach. The engineer, its reviewer and the discovery before them are one group.
#[view]
pub struct WorkstreamAgent {
    pub workstream_id: String,
    pub kind: WorkstreamKind,
    /// "Engineering", "Review".
    pub role: String,
    pub title: String,
    pub status: WorkstreamStatus,
    /// Its latest run; null for a workflow node's turn and before the first run.
    pub run_id: Option<String>,
    /// The workflow node's turn, for a discovery, review or debt workstream.
    pub turn_id: Option<String>,
    /// How that run or turn stands ("running").
    pub state: Option<String>,
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub runtime_id: Option<String>,
    /// The name of the computer it runs or ran on.
    pub computer: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub previous: Vec<WorkstreamLink>,
    pub next: Vec<WorkstreamLink>,
    /// The plan of the newest run that declared one.
    pub steps: Vec<RunStep>,
    /// Why a message to it is refused; null when it takes one.
    pub refuses_messages: Option<String>,
    /// What it waits for before a computer can run it; absent when it waits for none.
    #[contract(optional)]
    pub waiting: Option<String>,
    /// How it came to the computer it is on, when it moved there.
    #[contract(optional)]
    pub moved: Option<crate::computers::WorkMoveView>,
}

#[view]
pub struct WorkstreamAgents {
    /// The workstream the group was asked for.
    pub workstream_id: String,
    /// Oldest first.
    pub agents: Vec<WorkstreamAgent>,
}

/// One execution attempt group attached to a planning task.
#[view]
pub struct ProjectTaskWorkstreamView {
    pub id: String,
    pub title: String,
    pub status: WorkstreamStatus,
    pub branch: String,
    pub updated_at: String,
    pub pr_url: Option<String>,
    pub pr_number: Option<i64>,
    pub pr_provider: Option<String>,
    pub change_request: Option<ChangeRequestStatus>,
    pub latest_run: Option<RunView>,
    pub run_count: i64,
    pub stats: WorkstreamStats,
    /// The answer the last completed run left behind, when there is one.
    pub result_summary: Option<String>,
    /// Screenshots published by that run.
    pub result_images: Vec<ImageOutput>,
    /// That run's visual-evidence decision; null when it recorded none.
    pub result_visual_evidence: Option<VisualEvidence>,
    pub result_diffstat: Option<Diffstat>,
    /// Optional recommendations the engineer left at sign-off; not blockers.
    pub result_follow_ups: Vec<String>,
    /// The branch's CI as last observed; null before any read.
    pub ci: Option<CiObservation>,
    /// The step the latest run is on now; absent when it names none.
    #[contract(optional)]
    pub live_step: Option<RunStep>,
}

/// The design ticket linked from a feature ticket.
#[view]
pub struct ProjectTaskDesignLink {
    pub id: String,
    pub title: String,
    pub status: ProjectTaskStatus,
    pub stage: Option<DesignStage>,
    pub awaiting_gate: Option<DesignGate>,
    pub intent: Option<DesignIntent>,
    pub mode: Option<DesignOutputMode>,
}

/// Why a feature ticket is waiting on its design; derived, never stored.
#[view]
pub struct ProjectTaskDesignBlock {
    /// The linked design ticket the label opens.
    pub design_task_id: String,
    pub design_task_title: String,
    /// Current design stage; null when the review has not started.
    pub stage: Option<DesignStage>,
    /// The human gate the design is waiting on, if any.
    pub awaiting_gate: Option<DesignGate>,
}

/// A recorded, reversible human decision to skip a ticket's design gate.
#[view]
pub struct ProjectTaskDesignSkip {
    pub reason: String,
    pub skipped_by: String,
    pub skipped_at: String,
}

/// One proposed work package and the risk it removes.
#[view]
pub struct DiscoveryPackage {
    pub title: String,
    pub risk: String,
}

/// What the user decided on a discovery: who, when, and what was recorded.
#[view]
pub struct ProjectTaskDiscoveryDecision {
    pub kind: DiscoveryDecisionKind,
    pub decided_by: String,
    pub decided_at: String,
    pub accepted: Vec<String>,
    pub packages: Vec<DiscoveryPackage>,
    pub created_task_ids: Vec<String>,
}

/// The engineering agent's discovery result on a ticket, and the decision on it.
#[view]
pub struct ProjectTaskDiscovery {
    pub status: String,
    pub inspected: Vec<String>,
    pub could_not_inspect: Vec<String>,
    pub risks: Vec<String>,
    pub summary: String,
    pub recommendation: Option<String>,
    pub missing_access: Option<String>,
    /// The access the agent asked for while discovering, each with how it ended.
    pub asked: Vec<String>,
    /// Why no access request can give what is missing, when it asked for nothing.
    pub unrequestable: Option<String>,
    pub packages: Vec<DiscoveryPackage>,
    pub decision: Option<ProjectTaskDiscoveryDecision>,
    pub workstream_id: Option<String>,
    pub updated_at: String,
    /// The discovery step itself failed (its turn could not run), rather than asking a person.
    pub failed: bool,
    pub label: String,
    pub open: bool,
}

/// A repeat report's investigation: why the earlier fixes didn't hold, written before any code.
#[view]
pub struct ProjectTaskInvestigation {
    pub status: String,
    /// The earlier attempts it answers for, as the ticket names them ("#573"; a done ticket's
    /// title).
    pub earlier: Vec<String>,
    /// Why the earlier fixes didn't hold. Empty until recorded.
    pub why_earlier_fixes_did_not_hold: String,
    /// What `autopilot investigate` showed: the reads, commands and output that support it.
    pub evidence: Vec<String>,
    /// The access that is missing, when blocked.
    pub missing_access: Option<String>,
    /// The investigation run's workstream.
    pub workstream_id: Option<String>,
    pub updated_at: String,
    /// The state in words: one wording for the board, the ticket and the conversation.
    pub label: String,
    /// True while nothing may be implemented: the investigation has not been written yet, or waits
    /// on the user.
    pub open: bool,
}

/// The design loop state shown on a design ticket.
#[view]
pub struct ProjectTaskDesignView {
    pub review_id: String,
    pub intent: DesignIntent,
    pub mode: DesignOutputMode,
    pub pack_id: Option<String>,
    pub stage: DesignStage,
    pub awaiting_gate: Option<DesignGate>,
    pub status: DesignReviewStatus,
    pub pinned_spec_version_id: Option<String>,
    pub feature_task_id: Option<String>,
    pub feature_task_title: Option<String>,
}

/// The G3-pinned spec attached to the implementation ticket.
#[view]
pub struct ProjectTaskDesignSpecSummary {
    pub review_id: String,
    pub version_id: String,
    pub version: i64,
    pub title: String,
    pub mode: DesignOutputMode,
    pub direction_id: Option<String>,
    pub attached_at: String,
}

#[view]
pub struct ProjectTaskDesignSpec {
    #[contract(flatten)]
    pub summary: ProjectTaskDesignSpecSummary,
    /// Full artifact body; read with the ticket, not with every board card.
    pub body: String,
}

/// One ticket a note produced; the note's backlink collection.
#[view]
pub struct ProjectNoteTicketLink {
    pub id: String,
    pub title: String,
    pub status: ProjectTaskStatus,
}

/// The note a planning task was promoted from.
#[view]
pub struct ProjectTaskOriginNote {
    pub id: String,
    pub title: String,
    pub status: ProjectNoteStatus,
}

/// A rough note as the collection reads it.
#[view]
pub struct ProjectNoteSummary {
    pub id: String,
    pub project_id: String,
    /// May be empty for a raw note; the editor falls back to the first body line.
    pub title: String,
    pub excerpt: String,
    pub status: ProjectNoteStatus,
    /// The first ticket this note produced.
    pub promoted_task: Option<ProjectNoteTicketLink>,
    /// Every ticket this note produced, newest last.
    pub produced_tickets: Vec<ProjectNoteTicketLink>,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub promoted_at: Option<String>,
    pub archived_at: Option<String>,
    pub dismissed_at: Option<String>,
    pub dismissed_reason: Option<String>,
}

/// Where a note entered the store.
#[crate::contract(rename_all = "kebab-case")]
pub enum ProjectNoteCapturedVia {
    GlobalCapture,
    ProjectNotes,
    PmChat,
    Mcp,
}

#[crate::contract]
pub enum NoteRestoreState {
    Raw,
    Shaping,
}

/// A rough note with everything the editor needs.
#[view]
pub struct ProjectNoteView {
    #[contract(flatten)]
    pub summary: ProjectNoteSummary,
    pub body: String,
    /// The lifecycle state an archived note returns to on restore.
    pub archived_from: Option<NoteRestoreState>,
    /// The lifecycle state a dismissed note returns to on restore.
    pub dismissed_from: Option<NoteRestoreState>,
    pub created_by: String,
    pub updated_by: String,
    /// Present when the note arrived through global capture or the PM chat. Omitted for notes
    /// created inside a project, so the existing editor payload is unchanged.
    #[contract(optional)]
    pub captured_via: Option<Option<ProjectNoteCapturedVia>>,
    /// How the destination was chosen, recorded when the note was filed.
    #[contract(optional)]
    pub routing: Option<Option<NoteRoutingInfo>>,
    /// Newest-last provenance, present only after a note has moved projects.
    #[contract(optional)]
    pub transfers: Option<Vec<ProjectNoteTransfer>>,
}

#[view]
pub struct ExternalState {
    pub id: String,
    pub name: String,
    #[contract(rename = "type")]
    pub kind: String,
}

/// Sync metadata for a tracker-backed task.
#[view]
pub struct ProjectTaskSync {
    pub provider: String,
    pub last_synced_at: Option<String>,
    /// True when local values diverge from the last agreed snapshot.
    pub pending: bool,
    pub error: Option<String>,
}

#[view]
pub struct ProjectTaskStats {
    pub files_changed: i64,
    pub additions: i64,
    pub deletions: i64,
    pub commits: i64,
    pub tests_passed: i64,
    pub tests_failed: i64,
}

#[view]
pub struct ProjectTaskProgress {
    pub total: i64,
    pub done: i64,
    pub running: i64,
    pub needs_action: i64,
}

/// The worker harness/account/model a ticket starts on.
#[view]
pub struct ProjectTaskWorkerChoice {
    /// True only when the ticket itself carries a choice.
    pub explicit: bool,
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    /// The resolved choice in words.
    pub label: String,
    /// Null when usable; otherwise what is missing and where to fix it.
    pub blocking: Option<String>,
    /// The project default this ticket falls back to when it has no explicit choice.
    pub project: ProjectTaskWorkerDefault,
}

/// The project worker default a ticket falls back to.
#[view]
pub struct ProjectTaskWorkerDefault {
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    pub label: String,
}

/// What a board card and a ticket page share: everything except the large objective, pinned spec body and origin note.
#[view]
pub struct ProjectTaskCard {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub status: ProjectTaskStatus,
    pub sort_order: f64,
    pub kind: ProjectTaskKind,
    pub needs_design: bool,
    pub design_for_task_id: Option<String>,
    pub design_for_task_title: Option<String>,
    pub design_ticket: Option<ProjectTaskDesignLink>,
    /// Present only while a feature's linked design is not yet approved.
    pub design_block: Option<ProjectTaskDesignBlock>,
    /// Present while a human has skipped this ticket's design gate; not an approval.
    pub design_skip: Option<ProjectTaskDesignSkip>,
    /// Discovery result and decision; null before any discovery and on non-engineering tickets.
    pub discovery: Option<ProjectTaskDiscovery>,
    /// A repeat report's investigation; null on any other ticket.
    pub investigation: Option<ProjectTaskInvestigation>,
    /// Display state: an imported ticket the viewer has ignored.
    pub ignored: bool,
    pub design: Option<ProjectTaskDesignView>,
    pub external_source: Option<String>,
    pub external_id: Option<String>,
    pub external_identifier: Option<String>,
    pub external_number: Option<i64>,
    pub external_url: Option<String>,
    pub external_state: Option<ExternalState>,
    pub assignee: Option<ProjectTaskAssignee>,
    pub sync: Option<ProjectTaskSync>,
    pub delivery: ProjectTaskDelivery,
    /// The worker harness/account/model this ticket starts on.
    pub worker: ProjectTaskWorkerChoice,
    pub created_at: String,
    pub updated_at: String,
    /// Newest activity first.
    pub workstreams: Vec<ProjectTaskWorkstreamView>,
    pub stats: ProjectTaskStats,
    pub progress: ProjectTaskProgress,
}

/// A planning task with everything the ticket page reads.
#[view]
pub struct ProjectTaskView {
    #[contract(flatten)]
    pub card: ProjectTaskCard,
    pub objective: String,
    /// Present on the implementation ticket once G3 pins a spec.
    pub design_spec: Option<ProjectTaskDesignSpec>,
    /// The rough note this ticket was promoted from, when there is one. Loaded by the single-ticket
    /// read, not by the board list; the board payload must stay honest about not carrying the note
    /// join.
    pub origin_note: Option<ProjectTaskOriginNote>,
}

/// What a board card renders.
#[view]
pub struct ProjectTaskSummary {
    #[contract(flatten)]
    pub card: ProjectTaskCard,
    /// Pinned spec metadata, without the (potentially large) artifact body.
    pub design_spec_summary: Option<ProjectTaskDesignSpecSummary>,
}

pub type DeliverySource = String;

pub type TrackerLabels = IndexMap<String, String>;

#[view]
pub struct ProjectTaskDelivery {
    /// Who currently owns delivery-state changes for this task.
    pub source: DeliverySource,
    /// "Platform", "Linear", "GitHub Issues".
    pub label: String,
    /// The tracker this task belongs to (or would be exported to), when known.
    pub provider: Option<ProjectIntegrationProvider>,
    /// True only while a configured tracker is actually driving this task.
    pub active: bool,
    /// Why the platform is authoritative; null while a tracker is active.
    pub reason: Option<String>,
    /// The fallback exists because a tracker credential must be reauthorized.
    pub needs_reauthorization: bool,
}

/// One repository inside a project. A project is no longer defined by a repository: it owns a
/// collection of them. The workstream still targets exactly one repository, which is why this read
/// model carries the counts per repository as well as provider metadata.
#[view]
pub struct ProjectRepositoryView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub has_remote: bool,
    /// github, gitlab, or local.
    pub provider: String,
    /// Owner/group parsed from the remote, when one exists.
    pub organization: Option<String>,
    pub default_branch: String,
    pub sort_order: f64,
    /// Non-archived workstreams working in this repository.
    pub workstream_count: i64,
    pub active_workstreams: i64,
    /// The computers this repository is checked out on.
    #[contract(default)]
    pub local_sources: Vec<RepositoryLocalSource>,
}

/// Whether a stored credential can still be used. This is deliberately separate from `status` (the
/// last sync outcome): a connection can have a perfectly readable config and still be unable to
/// authenticate. Exactly one of these states is reported, so the UI never has to guess "configured
/// but broken" from a generic sync error.
#[crate::contract]
pub enum ProjectIntegrationAuthState {
    Connected,
    NeedsReauth,
    Disconnected,
}

#[view]
pub struct ProjectIntegrationAuth {
    pub state: ProjectIntegrationAuthState,
    /// Secret-free reason when the state is not `connected`; null when healthy.
    pub message: Option<String>,
    /// True when an in-place OAuth reconnect can repair this connection.
    pub reconnectable: bool,
}

#[crate::contract]
pub enum IntegrationSyncState {
    Idle,
    Ok,
    Error,
    Syncing,
}

#[view]
pub struct ProjectIntegrationStatus {
    pub state: IntegrationSyncState,
    pub message: Option<String>,
    #[contract(optional)]
    pub stats: Option<IndexMap<String, f64>>,
}

/// One tracker connection attached to a project.
#[view]
pub struct ProjectIntegrationView {
    pub id: String,
    pub project_id: String,
    pub provider: ProjectIntegrationProvider,
    pub name: String,
    pub enabled: bool,
    pub config: Map<String, Value>,
    /// Whether the provider has the credentials it needs.
    pub configured: bool,
    /// Durable authentication state, independent of the last sync result.
    pub auth: ProjectIntegrationAuth,
    /// Last sync outcome, kept readable even when it failed.
    pub status: ProjectIntegrationStatus,
    pub last_synced_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// What `auth` becomes at `at` without any write (an OAuth token expiring).
#[view]
pub struct PublishedAuthChange {
    pub at: String,
    pub auth: ProjectIntegrationAuth,
}

/// What the tracker in effect computes for one connection, stored on `project_integrations.published`. Never a secret.
#[view]
pub struct PublishedIntegration {
    pub config: Map<String, Value>,
    pub configured: bool,
    pub auth: ProjectIntegrationAuth,
    pub auth_from: Option<PublishedAuthChange>,
}

/// A tracker in effect, as `plugin_runtime` records it.
#[view]
pub struct TrackerInEffect {
    pub provider: String,
    pub label: String,
}

/// A forge in effect: it owns a remote whose lowercased host contains one of `remote_hosts_containing`.
#[view]
pub struct ForgeInEffect {
    pub id: String,
    pub label: String,
    #[contract(default)]
    pub remote_hosts_containing: Vec<String>,
}

/// What the plugins in effect provide, written to `plugin_runtime` after every reload.
#[view]
#[derive(Default)]
pub struct PluginsInEffect {
    #[contract(default)]
    pub tools: Vec<String>,
    #[contract(default)]
    pub trackers: Vec<TrackerInEffect>,
    #[contract(default)]
    pub forges: Vec<ForgeInEffect>,
    /// Each installed plugin's server status and what it provides, by plugin id.
    #[contract(default)]
    pub plugins: IndexMap<String, PluginInEffect>,
}

/// How one plugin's server half is doing after the last reload, and what it registered.
#[view]
#[derive(Default)]
pub struct PluginInEffect {
    #[contract(optional)]
    pub server: Option<PluginServerStatus>,
    #[contract(optional)]
    pub provides: Option<PluginProvides>,
}

fn tracker_usable(integration: &ProjectIntegrationView) -> bool {
    integration.enabled
        && integration.configured
        && integration.auth.state == ProjectIntegrationAuthState::Connected
        && integration.status.state != IntegrationSyncState::Error
}

fn unavailable_reason(label: &str, integration: Option<&ProjectIntegrationView>) -> String {
    let Some(integration) = integration else {
        return format!("No {label} connection is configured for this project; the Autopilot board is the source of truth.");
    };
    if !integration.enabled {
        return format!("The {label} connection is disabled; the Autopilot board is the source of truth.");
    }
    if integration.auth.state == ProjectIntegrationAuthState::NeedsReauth {
        let detail = integration.auth.message.as_deref().filter(|m| !m.is_empty()).map(|m| format!(" {m}")).unwrap_or_default();
        return format!(
            "{label} needs reauthorization before it can sync tickets.{detail} The Autopilot board is the source of truth until then."
        );
    }
    if !integration.configured {
        return format!("The {label} connection is not configured; the Autopilot board is the source of truth.");
    }
    let detail = integration.status.message.as_deref().filter(|m| !m.is_empty()).map(|m| format!(": {m}")).unwrap_or_default();
    format!("The {label} connection is not usable{detail}; the Autopilot board is the source of truth.")
}

fn platform(provider: Option<String>, reason: String, needs_reauthorization: bool) -> ProjectTaskDelivery {
    ProjectTaskDelivery {
        source: "platform".to_string(),
        label: "Platform".to_string(),
        provider,
        active: false,
        reason: Some(reason),
        needs_reauthorization,
    }
}

pub fn project_task_delivery(external_source: Option<&str>, integrations: &[ProjectIntegrationView], trackers: &TrackerLabels) -> ProjectTaskDelivery {
    let label = |provider: &str| trackers.get(provider).cloned().unwrap_or_else(|| provider.to_string());
    let source = external_source.filter(|source| !source.is_empty());
    let external = source.filter(|source| trackers.contains_key(*source));
    if let (Some(source), None) = (source, external) {
        return platform(None, format!("\"{source}\" is not a supported tracker; the Autopilot board is the source of truth."), false);
    }
    if let Some(external) = external {
        let integration = integrations.iter().find(|candidate| candidate.provider == external);
        if integration.is_some_and(tracker_usable) {
            return ProjectTaskDelivery {
                source: external.to_string(),
                label: label(external),
                provider: Some(external.to_string()),
                active: true,
                reason: None,
                needs_reauthorization: false,
            };
        }
        let reauth = integration.is_some_and(|integration| integration.auth.state == ProjectIntegrationAuthState::NeedsReauth);
        return platform(Some(external.to_string()), unavailable_reason(&label(external), integration), reauth);
    }
    let usable: Vec<_> = integrations.iter().filter(|integration| tracker_usable(integration)).collect();
    if usable.len() == 1 {
        let provider = &usable[0].provider;
        return platform(
            Some(provider.clone()),
            format!("No ticket is linked yet; the Autopilot board is the source of truth until {} adopts this card.", label(provider)),
            false,
        );
    }
    if usable.len() > 1 {
        return platform(
            None,
            "More than one tracker is configured and this card has no ticket; the Autopilot board is the source of truth.".to_string(),
            false,
        );
    }
    if let Some(broken) = integrations.iter().find(|candidate| candidate.auth.state == ProjectIntegrationAuthState::NeedsReauth) {
        return platform(Some(broken.provider.clone()), unavailable_reason(&label(&broken.provider), Some(broken)), true);
    }
    platform(
        None,
        if integrations.is_empty() {
            "No issue tracker is configured; the Autopilot board is the source of truth.".to_string()
        } else {
            "The configured tracker connection is not usable; the Autopilot board is the source of truth.".to_string()
        },
        false,
    )
}

/// A project's harness assignment from `project.configuration`; `allowed_harnesses: None` means the fleet is not narrowed.
#[view]
pub struct ProjectHarnessPolicy {
    pub allowed_harnesses: Option<Vec<String>>,
    pub default_harness: Option<String>,
    pub harness_accounts: IndexMap<String, String>,
    pub harness_models: IndexMap<String, String>,
    /// Ask Jev to choose the model when nothing else did; on unless turned off.
    pub auto_route_models: bool,
    /// Run on another allowed harness when the chosen one is not assigned or online; on unless `harnessFallback: false`.
    pub harness_fallback: bool,
}

#[crate::contract]
pub enum JevKeySource {
    Project,
    Install,
    Environment,
}

#[view]
pub struct JevRoutingView {
    pub configured: bool,
    pub source: Option<JevKeySource>,
    pub model: String,
    pub endpoint: String,
    pub timeout_ms: i64,
}

/// How this project's model routing is configured. Never the key itself.
#[view]
pub struct ProjectRoutingView {
    pub auto_route_models: bool,
    pub jev: JevRoutingView,
}

fn first_present<'a>(config: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| config.get(*key).filter(|value| !value.is_null()))
}

fn string_map(value: Option<&Value>) -> IndexMap<String, String> {
    let mut out = IndexMap::new();
    if let Some(Value::Object(map)) = value {
        for (key, entry) in map {
            let adapter = crate::js::trim(key);
            let Some(entry) = entry.as_str() else { continue };
            let profile = crate::js::trim(entry);
            if !adapter.is_empty() && !profile.is_empty() {
                out.insert(adapter.to_string(), profile.to_string());
            }
        }
    }
    out
}

pub fn project_harness_policy(configuration: &Value) -> ProjectHarnessPolicy {
    let empty = Map::new();
    let config = configuration.as_object().unwrap_or(&empty);
    let allowed = first_present(config, &["allowedHarnesses", "harnesses", "allowedAdapters"]);
    let default = first_present(config, &["defaultHarness", "defaultAdapter"]);
    ProjectHarnessPolicy {
        allowed_harnesses: allowed.and_then(crate::harness_settings::string_list),
        default_harness: default
            .and_then(Value::as_str)
            .map(crate::js::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string),
        harness_accounts: string_map(first_present(config, &["harnessAccounts", "accounts"])),
        harness_models: string_map(first_present(config, &["harnessModels", "models"])),
        auto_route_models: config.get("autoRouteModels") != Some(&Value::Bool(false))
            && config.get("autoRoute") != Some(&Value::Bool(false)),
        harness_fallback: config.get("harnessFallback") != Some(&Value::Bool(false)),
    }
}

pub fn project_allows_harness(policy: &ProjectHarnessPolicy, adapter: &str) -> bool {
    adapter == "scripted" || policy.allowed_harnesses.as_ref().is_none_or(|allowed| allowed.iter().any(|a| a == adapter))
}

pub fn project_harness_account<'a>(policy: &'a ProjectHarnessPolicy, adapter: &str) -> Option<&'a str> {
    policy.harness_accounts.get(adapter).map(String::as_str)
}

pub fn project_harness_model(policy: &ProjectHarnessPolicy, adapter: &str) -> Option<String> {
    normalize_harness_model(policy.harness_models.get(adapter).map(String::as_str), Some(adapter))
}

#[view]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub slug: String,
    /// Lifecycle stage in the portfolio.
    pub stage: ProjectStage,
    /// Optional project-level description, independent of any repository.
    #[contract(optional)]
    pub description: Option<String>,
    /// Optional so older snapshots still parse; the API always returns it.
    #[contract(optional)]
    pub repositories: Option<Vec<ProjectRepositoryView>>,
    #[contract(optional)]
    pub repository_count: Option<i64>,
    /// Primary repository name, kept for the one-repository call sites.
    pub repo_name: Option<String>,
    /// Whether any repository has a remote a provider could push to.
    pub has_remote: bool,
    /// Provider of the primary repository: github, gitlab, or local.
    pub provider: Option<String>,
    /// Null is the local-only bucket, not "no organisation yet".
    pub organization: Option<String>,
    /// Explicit tab order. Lower first; ties fall back to creation time.
    pub sort_order: f64,
    /// Where this project came from, when it was imported.
    pub source: Option<ImportSource>,
    /// Projects with in-flight work or open Conductor workspaces.
    pub active: bool,
    pub active_workstreams: i64,
    /// Planning tasks attached to this project.
    #[contract(optional)]
    pub task_count: Option<i64>,
    /// Project-level configuration, currently free-form. It lives on the project rather than on a
    /// repository so settings that apply to the whole combination (conventions, harness defaults,
    /// future metadata) have a home that is not an arbitrary repository row.
    #[contract(optional)]
    pub configuration: Option<Map<String, Value>>,
    /// The applications the project contains; empty means one implicit application.
    #[contract(optional)]
    pub applications: Option<Vec<crate::applications::ProjectApplication>>,
    /// `configuration` with harness settings resolved against the global defaults.
    #[contract(optional)]
    pub effective_configuration: Option<Map<String, Value>>,
    /// Where each harness setting in `effectiveConfiguration` came from.
    #[contract(optional)]
    pub configuration_sources: Option<IndexMap<HarnessSettingKey, HarnessSettingSource>>,
    /// Automatic model routing for this project: the switch and whether a Jev credential is
    /// available. The key itself never appears here.
    #[contract(optional)]
    pub routing: Option<ProjectRoutingView>,
    /// Tracker connections that belong to this project. They are project-scoped because two
    /// projects commonly point at different Linear teams.
    #[contract(optional)]
    pub integrations: Option<Vec<ProjectIntegrationView>>,
    /// Open/total Conductor workspaces, refreshed on import and boot sync.
    pub open_workspaces: i64,
    pub total_workspaces: i64,
    /// Most recent activity seen in the source workspace catalog.
    pub last_active_at: Option<String>,
    #[contract(optional)]
    pub created_at: Option<String>,
    #[contract(optional)]
    pub updated_at: Option<String>,
    /// What the project manager is doing or waiting on; absent when there is nothing to say.
    #[contract(optional)]
    pub activity: Option<crate::pending::ProjectActivity>,
}

/// Harness-native session metadata captured from the source tool.
#[view]
pub struct ConductorSessionSummary {
    /// Conductor's session row id.
    pub id: String,
    /// The harness as Conductor names it.
    pub harness: String,
    /// Autopilot adapter for that harness, when one exists.
    pub adapter: Option<String>,
    pub model: Option<String>,
    /// Harness-native conversation id, when Conductor recorded one.
    pub session_id: Option<String>,
}

/// Working-tree change summary read from the imported checkout.
#[view]
pub struct ConductorChangeSummary {
    pub files_changed: i64,
    pub additions: i64,
    pub deletions: i64,
}

/// One Conductor workspace (a git worktree on its own branch) captured while reading the catalog.
/// Only the open/unarchived rows become Autopilot workstreams at import time.
#[view]
pub struct ConductorWorkspaceSummary {
    pub id: String,
    pub name: String,
    pub branch: String,
    pub base_branch: Option<String>,
    pub path: Option<String>,
    pub state: String,
    pub archived: bool,
    pub updated_at: Option<String>,
    /// Conductor's own derived or manual status (`backlog`, `in-progress`, …).
    #[contract(optional)]
    pub status: Option<String>,
    /// Active/latest harness session for this workspace.
    #[contract(optional)]
    pub session: Option<Option<ConductorSessionSummary>>,
    /// Repository remote, carried on the workspace so the importer can link changes.
    #[contract(optional)]
    pub remote_url: Option<Option<String>>,
    /// Change summary when the workspace checkout could be read.
    #[contract(optional)]
    pub changes: Option<Option<ConductorChangeSummary>>,
}

/// A repository discovered in a Conductor installation.
#[view]
pub struct ConductorProjectCandidate {
    pub external_id: String,
    pub name: String,
    pub slug: String,
    pub organization: Option<String>,
    pub remote_url: Option<String>,
    /// Conductor's main checkout, used to seed the mirror without a network clone.
    pub root_path: Option<String>,
    pub root_path_exists: bool,
    pub default_branch: String,
    pub workspace_count: i64,
    pub open_workspace_count: i64,
    /// Individual workspaces, so import can create a workstream per open one.
    pub workspaces: Vec<ConductorWorkspaceSummary>,
    pub last_active_at: Option<String>,
    pub hidden: bool,
    pub available: bool,
    pub already_imported: bool,
    pub existing_project_id: Option<String>,
    pub reason: Option<String>,
}

#[view]
pub struct ConductorImportCounts {
    pub projects: i64,
    pub open_projects: i64,
    pub already_imported: i64,
}

#[view]
pub struct ConductorImportStatus {
    pub available: bool,
    pub db_path: Option<String>,
    pub detail: String,
    pub candidates: Vec<ConductorProjectCandidate>,
    pub organizations: Vec<String>,
    pub counts: ConductorImportCounts,
    pub checked_at: String,
}

/// Install-wide preferences.
#[view]
pub struct AppSettings {
    /// Apply available updates automatically while no run is active.
    pub auto_update: bool,
    /// Harness adapters every chat surface tries, in order, when nothing else picks one.
    #[contract(optional)]
    pub harness_fallback_order: Option<Vec<String>>,
    /// Harness setup every project inherits unless it overrides a value.
    #[contract(optional)]
    pub harness_defaults: Option<HarnessSettings>,
    /// What each workstream type may read and write; absent allows everything.
    #[contract(optional)]
    pub workstream_permissions: Option<crate::workstream_permissions::WorkstreamPermissions>,
    /// Whether a Jev key is available to everything that spans projects (voice); never the key.
    #[contract(optional)]
    pub jev: Option<InstallJevView>,
}

#[view]
pub struct InstallJevView {
    pub configured: bool,
    pub source: Option<JevKeySource>,
}

#[crate::contract]
pub enum RuntimeStatus {
    Online,
    Offline,
}

#[view]
pub struct RuntimeView {
    pub id: String,
    pub name: String,
    pub host: Option<String>,
    /// `machineIdFromRaw` reported by the worker; null for workers older than computers.
    pub machine_id: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub status: RuntimeStatus,
    pub last_seen: Option<String>,
    pub created_at: String,
    pub capabilities: Map<String, Value>,
    pub active_runs: i64,
    /// How many agents this computer runs at once: runs, PM turns and design stages together.
    pub max_concurrent: i64,
    /// The limit set for it in the app; null when it follows the worker or the default.
    pub max_concurrent_setting: Option<i64>,
    /// Canonical X25519 public key; null until the runtime presents one.
    pub public_key: Option<String>,
    /// Derived from the presented public key; null until the runtime presents one.
    pub fingerprint: Option<String>,
    pub approval_state: RuntimeApprovalState,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    /// Set when a known id returned with a different key; the approval does not carry over.
    pub key_changed_at: Option<String>,
    pub rejected_at: Option<String>,
    pub removed_at: Option<String>,
    /// The id of the computer that made it for one workstream; null for a computer of the user's own.
    pub made_by: Option<String>,
}

#[view]
pub struct Snapshot {
    pub cursor: i64,
    pub projects: Vec<ProjectView>,
    pub workstreams: Vec<WorkstreamView>,
    pub runtimes: Vec<RuntimeView>,
    pub now: String,
}

/// The build the server runs (`GET /api/version`).
#[view]
pub struct AppVersion {
    pub sha: String,
    pub branch: String,
    pub started_at: String,
}

/// A ticket named by id and title.
#[view]
pub struct TicketRef {
    pub id: String,
    pub title: String,
}

/// The pinned design spec's identity (not its body).
#[view]
pub struct RunTaskDesignSpec {
    pub review_id: String,
    pub version_id: String,
    pub version: i64,
    pub title: String,
}

/// A reference to an image the run was given.
#[view]
pub struct RunTaskAttachment {
    #[contract(flatten)]
    pub attachment: AttachmentRef,
    /// False when the bytes could not be read at run start. Absent on older captures.
    #[contract(optional)]
    pub readable: Option<bool>,
    /// Why an unreadable attachment was missing from the lease.
    pub reason: Option<Option<String>>,
}

/// The ticket as a run started from it, persisted on the run once; later edits never rewrite it.
#[view]
pub struct RunTaskSnapshot {
    pub task_id: String,
    pub title: String,
    /// The full description, untruncated.
    pub description: String,
    pub kind: ProjectTaskKind,
    /// Tracker identity, when the ticket came from one.
    pub identifier: Option<String>,
    pub url: Option<String>,
    /// The tracker's workflow state name at that point.
    pub state: Option<String>,
    /// The pinned design spec's identity (not its body), when one was attached.
    pub design_spec: Option<RunTaskDesignSpec>,
    pub design_ticket: Option<TicketRef>,
    /// The design ticket this ticket serves, when it is one.
    pub design_for: Option<TicketRef>,
    /// References to the images the run was given.
    pub attachments: Vec<RunTaskAttachment>,
    /// Hash of the content fields; compared with the live ticket for the notice.
    pub fingerprint: String,
    pub captured_at: String,
}

/// One project instruction entry as the run received it.
#[view]
pub struct RunContextPlaybookEntry {
    pub key: String,
    pub label: String,
    pub value: String,
    /// The agent-recorded caveat shown with this entry, when there is one.
    pub note: Option<String>,
    /// The run that recorded this entry, when an agent did.
    pub recorded_by: Option<String>,
}

/// One tool the lease advertised.
#[view]
pub struct RunContextToolGrant {
    pub id: String,
    pub name: String,
    pub permission: String,
    pub version: i64,
    pub scope: ToolScopeKind,
    /// What a plugin tool tells the agent, verbatim; absent for the built-in tools.
    pub usage: Option<String>,
}

/// A tool the run did not get, and why.
#[view]
pub struct RunContextWithheldTool {
    pub id: String,
    pub name: String,
    pub reason: String,
}

/// One command or tool a run may use without asking.
#[view]
pub struct RunContextApprovalRule {
    /// `bash:<words>` or `tool:<Name>`; `tool_approval_rule_label` gives the text the user reads.
    pub rule: String,
    pub source: ToolApprovalRuleSource,
}

/// One pinned design file materialised for the run.
#[view]
pub struct RunContextDesignAsset {
    pub path: String,
    /// The chosen visual's HTML, when the pinned spec is written text.
    pub body: Option<String>,
}

/// The approved, pinned design this run received.
#[view]
pub struct RunContextDesign {
    pub review_id: String,
    pub version_id: String,
    pub version: i64,
    pub title: String,
    pub mode: String,
    pub format: String,
    pub path: String,
    pub relative_path: Option<String>,
    /// The artifact itself, captured so a later design edit cannot rewrite it.
    pub body: Option<String>,
    pub asset: Option<RunContextDesignAsset>,
}

/// One environment grant as it stood when the run started: presence, scope and revocation, never the credential.
#[view]
pub struct RunContextAccessGrant {
    pub id: String,
    pub environment: String,
    pub identity: String,
    pub kind: String,
    pub scope: String,
    pub state: String,
    pub state_label: String,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
}

/// A plugin tool advertised to the run, with what the agent was told about it.
#[view]
pub struct RunContextPluginTool {
    pub id: String,
    pub usage: String,
}

#[view]
pub struct RunContextPrompt {
    pub title: String,
    pub risk: String,
    /// The exact objective handed to the worker, after instructions, discovery and memory.
    pub objective: String,
    /// The prompt parts the lease granted, in order.
    pub parts: Vec<String>,
    /// What plugins added to this role's instructions, verbatim.
    pub plugin_instructions: Vec<String>,
    /// Plugin tools advertised to the run, with what the agent was told about each.
    pub plugin_tools: Vec<RunContextPluginTool>,
}

#[view]
pub struct RunContextProjectInstructions {
    pub entries: Vec<RunContextPlaybookEntry>,
    /// The entries the run was told to record, when recording was granted.
    pub record_offered: bool,
    pub missing: Vec<String>,
}

#[view]
pub struct RunContextHarness {
    pub adapter: String,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    pub profile_name: Option<String>,
    pub runtime_id: Option<String>,
    pub runtime_name: Option<String>,
    pub resume_session: bool,
    pub conflict_fix: bool,
}

/// Shell commands and harness tools the run could use without a per-call approval when it started.
#[view]
pub struct RunContextApprovals {
    /// The project allowed every tool call without asking.
    pub auto_approve: bool,
    pub rules: Vec<RunContextApprovalRule>,
}

#[view]
pub struct RunContextTools {
    pub granted: Vec<RunContextToolGrant>,
    pub withheld: Vec<RunContextWithheldTool>,
    /// Absent on runs captured before approvals were recorded.
    #[contract(optional)]
    pub approvals: Option<RunContextApprovals>,
}

/// The vault credential the lease carried; never its ciphertext.
#[view]
pub struct RunContextHarnessCredential {
    pub present: bool,
    pub kind: Option<String>,
    pub env_var: Option<String>,
    pub profile_id: Option<String>,
}

/// A subscription broker capability; never its token.
#[view]
pub struct RunContextBrokerCredential {
    pub present: bool,
    pub account_id: Option<String>,
    pub harness_id: Option<String>,
}

#[view]
pub struct RunContextCredentials {
    pub billing: Option<RunBilling>,
    pub harness: Option<RunContextHarnessCredential>,
    pub broker: Option<RunContextBrokerCredential>,
    pub access: Vec<RunContextAccessGrant>,
}

#[view]
pub struct RunContextRepository {
    pub id: Option<String>,
    pub name: Option<String>,
    pub remote: Option<String>,
    pub provider: Option<String>,
    pub provider_label: Option<String>,
    pub branch: String,
    pub base_branch: String,
    pub base_sha: Option<String>,
    pub mode: String,
    /// The branch this run may push, when it has a repository.
    pub push_branch: Option<String>,
    pub read: bool,
    pub push: bool,
    pub open_change_request: bool,
    pub forge_credential: bool,
}

/// An image the run was given, and whether its bytes reached the lease.
#[view]
pub struct RunContextAttachment {
    #[contract(flatten)]
    pub attachment: AttachmentRef,
    pub readable: bool,
    pub reason: Option<String>,
}

/// What a run was given and what it could reach when it was leased; captured once, never rewritten.
#[view]
pub struct RunContextSnapshot {
    pub captured_at: String,
    pub prompt: RunContextPrompt,
    pub project_instructions: RunContextProjectInstructions,
    pub harness: RunContextHarness,
    pub tools: RunContextTools,
    pub credentials: RunContextCredentials,
    pub repository: RunContextRepository,
    pub design: Option<RunContextDesign>,
    pub attachments: Vec<RunContextAttachment>,
}

/// Whether a run's context snapshot exists, is still pending, or predates capture.
#[crate::contract]
pub enum RunContextState {
    Captured,
    Pending,
    Missing,
    None,
}

/// The ticket as it is now, for the link.
#[view]
pub struct WorkstreamTaskRef {
    pub id: String,
    pub project_id: String,
    pub title: String,
}

/// `GET /api/workstreams/:id/task-snapshot`.
#[view]
pub struct WorkstreamTaskSnapshot {
    pub run_id: Option<String>,
    pub run_status: Option<String>,
    /// The linked ticket, from the workstream or else the snapshot.
    pub task_id: Option<String>,
    /// Null: no linked ticket, or a run recorded before snapshots existed.
    pub snapshot: Option<RunTaskSnapshot>,
    /// The ticket now, for the link; null when it no longer exists.
    pub current: Option<WorkstreamTaskRef>,
    /// The ticket's content differs from the snapshot (or it is gone).
    pub changed: bool,
    /// What the run was given; null when it predates capture.
    pub context: Option<RunContextSnapshot>,
    /// Why the run is on its computer, or why it still waits; null when nothing is recorded.
    pub placement: Option<PlacementView>,
    /// Why the run was stopped before it started (`design_missing`): its design is missing, unpinned or unreadable.
    pub design_missing: Option<String>,
    pub context_state: RunContextState,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn harness_policy_reads_old_keys_and_defaults_routing_on() {
        let policy = project_harness_policy(&json!({
            "harnesses": "claude, codex,claude",
            "defaultAdapter": " codex ",
            "accounts": { "claude": " p1 ", "codex": 3 },
            "autoRoute": false
        }));
        assert_eq!(policy.allowed_harnesses, Some(vec!["claude".to_string(), "codex".to_string()]));
        assert_eq!(policy.default_harness.as_deref(), Some("codex"));
        assert_eq!(project_harness_account(&policy, "claude"), Some("p1"));
        assert_eq!(project_harness_account(&policy, "codex"), None);
        assert!(!policy.auto_route_models);
        assert!(project_allows_harness(&policy, "scripted"));
        assert!(!project_allows_harness(&policy, "grok"));
        assert!(project_harness_policy(&json!({})).auto_route_models);
        assert!(project_harness_policy(&json!({})).harness_fallback, "fallback is on unless turned off");
        assert!(!project_harness_policy(&json!({ "harnessFallback": false })).harness_fallback);
    }

    #[test]
    fn delivery_falls_back_to_the_platform_honestly() {
        assert_eq!(
            project_task_delivery(None, &[], &TrackerLabels::new()).reason.as_deref(),
            Some("No issue tracker is configured; the Autopilot board is the source of truth.")
        );
        let trackers: TrackerLabels = [("linear".to_string(), "Linear".to_string())].into_iter().collect();
        let unsupported = project_task_delivery(Some("jira"), &[], &trackers);
        assert_eq!(unsupported.source, "platform");
        assert!(unsupported.reason.unwrap().starts_with("\"jira\" is not a supported tracker"));
        assert_eq!(
            project_task_delivery(Some("linear"), &[], &trackers).reason.as_deref(),
            Some("No Linear connection is configured for this project; the Autopilot board is the source of truth.")
        );
    }

    #[test]
    fn a_workflow_capability_names_its_step_kind() {
        assert_eq!(WorkstreamKind::from_capability("discovery"), Some(WorkstreamKind::Discovery));
        assert_eq!(WorkstreamKind::from_capability("review"), Some(WorkstreamKind::Review));
        assert_eq!(WorkstreamKind::from_capability("debt.post_merge"), Some(WorkstreamKind::Debt));
        assert_eq!(WorkstreamKind::from_capability("debt.scan"), Some(WorkstreamKind::Debt));
        assert_eq!(WorkstreamKind::from_capability("design"), None);
    }

    #[test]
    fn every_node_turn_is_listed_in_a_step() {
        assert_eq!(WorkstreamKind::of_node_turn(Some("review")), WorkstreamKind::Review);
        assert_eq!(WorkstreamKind::of_node_turn(Some("formal.scan")), WorkstreamKind::Background);
        assert_eq!(WorkstreamKind::of_node_turn(None), WorkstreamKind::Background);
    }

    #[test]
    fn only_the_engineering_step_writes() {
        assert!(!WorkstreamKind::Work.read_only());
        for kind in [WorkstreamKind::Investigation, WorkstreamKind::Discovery, WorkstreamKind::Review, WorkstreamKind::Debt, WorkstreamKind::Release, WorkstreamKind::Background] {
            assert!(kind.read_only(), "{kind} reads only");
        }
        assert_eq!(WorkstreamKind::from_stored(None), WorkstreamKind::Work);
        assert_eq!(WorkstreamKind::from_stored(Some("something-newer")), WorkstreamKind::Work);
        assert_eq!(WorkstreamKind::from_stored(Some("review")), WorkstreamKind::Review);
    }
}
