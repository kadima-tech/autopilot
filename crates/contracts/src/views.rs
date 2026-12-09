//! The read models the API serves (the "Read models" section of `index.ts`),
//! with the two rules that are computed from them: which delivery state owns a
//! ticket, and a project's harness policy.

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::attachments::ImageOutput;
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
use crate::project_vault::RepositoryLocalSource;
use crate::runtime_identity::RuntimeApprovalState;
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
    pub created_at: String,
}

/* ------------------------------------------------------------------ */
/* Usage                                                               */
/* ------------------------------------------------------------------ */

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
    pub source: RunUsageSource,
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
    pub measured_runs: i64,
    pub unavailable_runs: i64,
}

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
    pub updated_at: Option<String>,
}

/* ------------------------------------------------------------------ */
/* Runs and workstreams                                                */
/* ------------------------------------------------------------------ */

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

/// What a workstream is for, which is also the step of the workflow it is.
/// `work` is the engineering step and ends in a change request; an
/// `investigation` only reads and reports its findings to the PM that started
/// it. `discovery`, `review` and `debt` are the workflow's node steps (a node
/// turn's own workstream): they read and judge, never write.
///
/// Workstreams form a chain shaped like the workflow they follow
/// (Discovery → Engineering → Review), linked by [`WorkstreamLinkRelation`].
#[crate::contract(derive(Default))]
pub enum WorkstreamKind {
    #[default]
    Work,
    Investigation,
    Discovery,
    Review,
    Debt,
    /// A release the user started: checks, then the project's release runbook.
    Release,
}

impl WorkstreamKind {
    /// The kind a node container's capability gives its step workstream, or
    /// `None` for a capability that is not a workflow step of its own.
    pub fn from_capability(capability: &str) -> Option<Self> {
        match capability {
            "discovery" => Some(WorkstreamKind::Discovery),
            "review" => Some(WorkstreamKind::Review),
            "debt.post_merge" => Some(WorkstreamKind::Debt),
            _ => None,
        }
    }

    /// The stored kind, `work` for anything unknown (an older or newer writer).
    pub fn from_stored(value: Option<&str>) -> Self {
        value.and_then(WorkstreamKind::from_wire).unwrap_or_default()
    }

    /// The step's name, one wording for every place that marks it.
    pub const fn label(self) -> &'static str {
        match self {
            WorkstreamKind::Work => "Engineering",
            WorkstreamKind::Investigation => "Investigation",
            WorkstreamKind::Discovery => "Discovery",
            WorkstreamKind::Review => "Review",
            WorkstreamKind::Debt => "Tech debt",
            WorkstreamKind::Release => "Release",
        }
    }

    /// Whether the workstream only reads: it never commits to its branch and
    /// never opens a change request of its own.
    pub const fn read_only(self) -> bool {
        !matches!(self, WorkstreamKind::Work)
    }
}

/// How one workstream hands control to another. `next` follows the workflow
/// forward (Discovery → Engineering → Review); `continue` carries the same
/// step on in a new workstream (a fork); `return` hands control back to an
/// earlier step (a review sending the work back to engineering).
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
    #[contract(optional)]
    pub project_task_id: Option<Option<String>>,
    pub title: String,
    pub objective: String,
    pub status: WorkstreamStatus,
    pub branch: String,
    pub base_branch: String,
    #[contract(default)]
    pub kind: WorkstreamKind,
    pub repo_id: Option<String>,
    #[contract(optional)]
    pub repo_name: Option<Option<String>>,
    #[contract(optional)]
    pub repo_url: Option<Option<String>>,
    #[contract(optional)]
    pub repo_provider: Option<Option<String>>,
    pub source: Option<ImportSource>,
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
    pub result_summary: Option<String>,
    pub result_images: Vec<ImageOutput>,
    pub result_visual_evidence: Option<VisualEvidence>,
    pub result_diffstat: Option<Diffstat>,
    /// Optional recommendations the engineer left at sign-off; not blockers.
    pub result_follow_ups: Vec<String>,
    /// The branch's CI as last observed; null before any read.
    pub ci: Option<CiObservation>,
}

/* ------------------------------------------------------------------ */
/* Tickets                                                             */
/* ------------------------------------------------------------------ */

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
    pub design_task_id: String,
    pub design_task_title: String,
    pub stage: Option<DesignStage>,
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

/// A repeat report's investigation on a ticket (`repeat-report.ts`): why the
/// earlier fixes didn't hold, written before any code.
#[view]
pub struct ProjectTaskInvestigation {
    pub status: String,
    pub earlier: Vec<String>,
    pub why_earlier_fixes_did_not_hold: String,
    pub evidence: Vec<String>,
    pub missing_access: Option<String>,
    pub workstream_id: Option<String>,
    pub updated_at: String,
    pub label: String,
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
    pub title: String,
    pub excerpt: String,
    pub status: ProjectNoteStatus,
    /// The first ticket this note produced.
    pub promoted_task: Option<ProjectNoteTicketLink>,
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
    pub archived_from: Option<NoteRestoreState>,
    pub dismissed_from: Option<NoteRestoreState>,
    pub created_by: String,
    pub updated_by: String,
    #[contract(optional)]
    pub captured_via: Option<Option<ProjectNoteCapturedVia>>,
    #[contract(optional)]
    pub routing: Option<Option<NoteRoutingInfo>>,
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

/// What a board card and a ticket page share: everything except the
/// potentially large objective, pinned spec body and origin note.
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
    pub design_spec: Option<ProjectTaskDesignSpec>,
    pub origin_note: Option<ProjectTaskOriginNote>,
}

/// What a board card renders.
#[view]
pub struct ProjectTaskSummary {
    #[contract(flatten)]
    pub card: ProjectTaskCard,
    pub design_spec_summary: Option<ProjectTaskDesignSpecSummary>,
}

/* ------------------------------------------------------------------ */
/* Delivery: who owns a ticket's status                                */
/* ------------------------------------------------------------------ */

/// `platform`, or the id of the tracker that owns delivery-state changes.
pub type DeliverySource = String;

/// The trackers in effect, by id, with the name each is shown under ("Linear", "GitHub Issues").
pub type TrackerLabels = IndexMap<String, String>;

#[view]
pub struct ProjectTaskDelivery {
    pub source: DeliverySource,
    /// "Platform", "Linear", "GitHub Issues".
    pub label: String,
    pub provider: Option<ProjectIntegrationProvider>,
    /// True only while a configured tracker is actually driving this task.
    pub active: bool,
    /// Why the platform is authoritative; null while a tracker is active.
    pub reason: Option<String>,
    /// The fallback exists because a tracker credential must be reauthorized.
    pub needs_reauthorization: bool,
}

#[view]
pub struct ProjectRepositoryView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub has_remote: bool,
    /// github, gitlab, or local.
    pub provider: String,
    pub organization: Option<String>,
    pub default_branch: String,
    pub sort_order: f64,
    pub workstream_count: i64,
    pub active_workstreams: i64,
    /// The computers this repository is checked out on.
    #[contract(default)]
    pub local_sources: Vec<RepositoryLocalSource>,
}

#[crate::contract]
pub enum ProjectIntegrationAuthState {
    Connected,
    NeedsReauth,
    Disconnected,
}

#[view]
pub struct ProjectIntegrationAuth {
    pub state: ProjectIntegrationAuthState,
    pub message: Option<String>,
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
    pub configured: bool,
    pub auth: ProjectIntegrationAuth,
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

/// What the tracker in effect computes for one connection, stored on the row
/// (`project_integrations.published`) by the plugin runtime. Never a secret.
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

/// Which delivery state wins right now. The platform is the fallback, not an
/// error: only a task linked to a working tracker in effect hands status to it.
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

/* ------------------------------------------------------------------ */
/* Projects and their harness policy                                   */
/* ------------------------------------------------------------------ */

/// A project's harness assignment, read from `project.configuration`.
/// `allowed_harnesses: None` means the project has not narrowed the fleet.
#[view]
pub struct ProjectHarnessPolicy {
    pub allowed_harnesses: Option<Vec<String>>,
    pub default_harness: Option<String>,
    pub harness_accounts: IndexMap<String, String>,
    pub harness_models: IndexMap<String, String>,
    /// Ask Jev to choose the model when nothing else did; on unless turned off.
    pub auto_route_models: bool,
    /// Run on another allowed harness when the chosen one is not assigned or
    /// not online, recording why; on unless `harnessFallback: false`.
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

/// Only string values survive; a malformed entry is ignored.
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

/// Read the harness policy out of a project's free-form configuration,
/// accepting the older keys a hand-edited config may use.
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

/// Whether a project may run an adapter. `scripted` is the platform's own
/// test double and is always allowed.
pub fn project_allows_harness(policy: &ProjectHarnessPolicy, adapter: &str) -> bool {
    adapter == "scripted" || policy.allowed_harnesses.as_ref().is_none_or(|allowed| allowed.iter().any(|a| a == adapter))
}

/// The imported account (profile id) this project pins for an adapter.
pub fn project_harness_account<'a>(policy: &'a ProjectHarnessPolicy, adapter: &str) -> Option<&'a str> {
    policy.harness_accounts.get(adapter).map(String::as_str)
}

/// The model this project pins for an adapter; [`HARNESS_DEFAULT_MODEL`] for
/// the explicit harness-default choice.
///
/// [`HARNESS_DEFAULT_MODEL`]: crate::harness::HARNESS_DEFAULT_MODEL
pub fn project_harness_model(policy: &ProjectHarnessPolicy, adapter: &str) -> Option<String> {
    normalize_harness_model(policy.harness_models.get(adapter).map(String::as_str), Some(adapter))
}

#[view]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub stage: ProjectStage,
    #[contract(optional)]
    pub description: Option<String>,
    /// Optional so older snapshots still parse; the API always returns it.
    #[contract(optional)]
    pub repositories: Option<Vec<ProjectRepositoryView>>,
    #[contract(optional)]
    pub repository_count: Option<i64>,
    pub repo_name: Option<String>,
    pub has_remote: bool,
    pub provider: Option<String>,
    /// Null is the local-only bucket, not "no organisation yet".
    pub organization: Option<String>,
    pub sort_order: f64,
    pub source: Option<ImportSource>,
    pub active: bool,
    pub active_workstreams: i64,
    #[contract(optional)]
    pub task_count: Option<i64>,
    #[contract(optional)]
    pub configuration: Option<Map<String, Value>>,
    #[contract(optional)]
    pub applications: Option<Vec<crate::applications::ProjectApplication>>,
    #[contract(optional)]
    pub effective_configuration: Option<Map<String, Value>>,
    #[contract(optional)]
    pub configuration_sources: Option<IndexMap<HarnessSettingKey, HarnessSettingSource>>,
    #[contract(optional)]
    pub routing: Option<ProjectRoutingView>,
    #[contract(optional)]
    pub integrations: Option<Vec<ProjectIntegrationView>>,
    pub open_workspaces: i64,
    pub total_workspaces: i64,
    pub last_active_at: Option<String>,
    #[contract(optional)]
    pub created_at: Option<String>,
    #[contract(optional)]
    pub updated_at: Option<String>,
}

/* ------------------------------------------------------------------ */
/* Conductor import                                                    */
/* ------------------------------------------------------------------ */

/// Harness-native session metadata captured from the source tool.
#[view]
pub struct ConductorSessionSummary {
    pub id: String,
    /// The harness as Conductor names it.
    pub harness: String,
    /// Autopilot adapter for that harness, when one exists.
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub session_id: Option<String>,
}

#[view]
pub struct ConductorChangeSummary {
    pub files_changed: i64,
    pub additions: i64,
    pub deletions: i64,
}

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
    #[contract(optional)]
    pub status: Option<String>,
    #[contract(optional)]
    pub session: Option<Option<ConductorSessionSummary>>,
    #[contract(optional)]
    pub remote_url: Option<Option<String>>,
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
    pub root_path: Option<String>,
    pub root_path_exists: bool,
    pub default_branch: String,
    pub workspace_count: i64,
    pub open_workspace_count: i64,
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
    pub auto_update: bool,
    #[contract(optional)]
    pub harness_fallback_order: Option<Vec<String>>,
    #[contract(optional)]
    pub harness_defaults: Option<HarnessSettings>,
    /// Whether a Jev key is available to everything that spans projects (voice); never the key.
    #[contract(optional)]
    pub jev: Option<InstallJevView>,
}

#[view]
pub struct InstallJevView {
    pub configured: bool,
    pub source: Option<JevKeySource>,
}

/* ------------------------------------------------------------------ */
/* Runtimes and the snapshot                                           */
/* ------------------------------------------------------------------ */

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
    pub public_key: Option<String>,
    pub fingerprint: Option<String>,
    pub approval_state: RuntimeApprovalState,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub key_changed_at: Option<String>,
    pub rejected_at: Option<String>,
    pub removed_at: Option<String>,
}

#[view]
pub struct Snapshot {
    pub cursor: i64,
    pub projects: Vec<ProjectView>,
    pub workstreams: Vec<WorkstreamView>,
    pub runtimes: Vec<RuntimeView>,
    pub now: String,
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
        assert_eq!(WorkstreamKind::from_capability("design"), None);
    }

    #[test]
    fn only_the_engineering_step_writes() {
        assert!(!WorkstreamKind::Work.read_only());
        for kind in [WorkstreamKind::Investigation, WorkstreamKind::Discovery, WorkstreamKind::Review, WorkstreamKind::Debt, WorkstreamKind::Release] {
            assert!(kind.read_only(), "{kind} reads only");
        }
        assert_eq!(WorkstreamKind::from_stored(None), WorkstreamKind::Work);
        assert_eq!(WorkstreamKind::from_stored(Some("something-newer")), WorkstreamKind::Work);
        assert_eq!(WorkstreamKind::from_stored(Some("review")), WorkstreamKind::Review);
    }
}
