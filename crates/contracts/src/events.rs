use serde_json::{Map, Value};

use crate::agent_threads::{AgentAuthorInput, AgentThreadRef};
use crate::attachments::{AttachmentRef, ImageOutput};
use crate::delegations::PersonDecision;
use crate::run_steps::{RunStep, MAX_RUN_STEPS};
use crate::domain::{PushRefusalKind, Risk, Severity, WorkspaceMode, WorkstreamStatus};
use crate::visual_evidence::VisualEvidence;
use crate::workstream_presentation::CiCheckState;
use crate::{contract, payloads, view};

#[contract]
pub struct Diffstat {
    pub files: f64,
    pub additions: f64,
    pub deletions: f64,
}

#[contract]
pub struct WorkstreamCreated {
    #[contract(id)]
    pub project_id: String,
    pub title: String,
    #[contract(default)]
    pub goal: String,
    pub branch: String,
    pub base_branch: String,
    /// Absent for an investigation, which has no repository.
    #[contract(id)]
    pub repo_id: Option<String>,
}

#[contract]
pub struct ImportedStats {
    #[contract(default)]
    pub files_changed: f64,
    #[contract(default)]
    pub additions: f64,
    #[contract(default)]
    pub deletions: f64,
}

/// An existing external workspace became an Autopilot workstream.
#[contract]
pub struct WorkstreamImported {
    pub source: String,
    pub workspace_id: String,
    #[contract(default)]
    pub workspace_name: String,
    pub branch: String,
    pub base_branch: String,
    #[contract(default)]
    pub state: String,
    /// The source tool's status, translated.
    pub status: Option<WorkstreamStatus>,
    pub stats: Option<ImportedStats>,
    #[contract(nullish)]
    pub adapter: Option<String>,
    #[contract(nullish)]
    pub harness: Option<String>,
    #[contract(nullish)]
    pub model: Option<String>,
    #[contract(nullish)]
    pub session_id: Option<String>,
    #[contract(nullish)]
    pub remote_url: Option<String>,
    pub has_changes: Option<bool>,
}

#[contract]
pub struct TaskCreated {
    #[contract(id)]
    pub task_id: String,
    pub title: String,
    #[contract(default)]
    pub objective: String,
    pub risk: Risk,
    #[contract(default)]
    pub requires_approval: bool,
    #[contract(default)]
    pub attachments: Vec<AttachmentRef>,
}

#[contract(derive(Default))]
pub enum ProjectTaskStartMode {
    #[default]
    Workstream,
    Approval,
    Design,
}

/// A user moved a planning card into In Progress and the board started work.
#[contract]
pub struct ProjectTaskStarted {
    #[contract(id)]
    pub project_task_id: String,
    #[contract(id)]
    pub project_id: String,
    #[contract(default = "board")]
    pub trigger: String,
    #[contract(default)]
    pub mode: ProjectTaskStartMode,
    #[contract(id)]
    pub workstream_id: Option<String>,
    #[contract(id)]
    pub approval_id: Option<String>,
    #[contract(default)]
    pub message: String,
}

/// The engineering agent recorded the result of discovery; `message` is the conversation's account of it.
#[contract]
pub struct DiscoveryRecorded {
    #[contract(id)]
    pub project_task_id: String,
    pub status: String,
    #[contract(default)]
    pub message: String,
    /// A block's access request: the approval the run holds on until the user answers it.
    #[contract(id)]
    pub approval_id: Option<String>,
}

/// What resolved an open discovery (the PM or a human on the ticket).
#[contract]
pub enum DiscoveryDecisionKind {
    Split,
    AcceptRisk,
}

/// An open discovery was resolved: split it or accept the risk.
#[contract]
pub struct DiscoveryDecided {
    #[contract(id)]
    pub project_task_id: String,
    pub decision: DiscoveryDecisionKind,
    #[contract(default)]
    pub message: String,
}

/// What the workflow did on its own after a review, shown in the timeline.
#[contract]
pub enum ReviewAutomationAction {
    Retrigger,
    RoundLimit,
    Merge,
    MergeBlocked,
    Returned,
    ReturnFailed,
    /// The reviewer committed changes of its own, on a branch the engineer can take them from.
    Suggestion,
    /// The review lacked access to something, so it did not decide.
    BlockedOnAccess,
    /// The review agent approved the change, and a person has the last word.
    NeedsPerson,
}

/// Where a workflow step's node turn stands.
#[contract]
pub enum StepState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// A workflow step workstream's node turn moved on (`discovery`, `review`, `debt`).
#[contract]
pub struct StepStatus {
    #[contract(id)]
    pub turn_id: String,
    pub status: StepState,
    #[contract(default)]
    pub message: String,
    /// The turn's agent events are kept on this workstream; absent on steps recorded before they were.
    pub records_turns: Option<bool>,
}

/// A workflow node an event left or reached, as the project's workflow named it then.
#[contract]
pub struct WorkflowNodeRef {
    pub id: String,
    pub title: String,
    pub capability: Option<String>,
}

/// A workflow event was sent along the project's links; `reached` is empty when no link carries it.
#[contract]
pub struct WorkflowDelivered {
    pub event: String,
    pub from: Option<WorkflowNodeRef>,
    #[contract(default)]
    pub reached: Vec<WorkflowNodeRef>,
    #[contract(default)]
    pub message: String,
}

/// The workflow acted on a review's result without a person.
#[contract]
pub struct ReviewAutomated {
    pub action: ReviewAutomationAction,
    #[contract(default)]
    pub message: String,
    /// The automatic round this started, from 1.
    #[contract(min = 0)]
    pub round: Option<i64>,
    /// The most automatic rounds the review node allows.
    #[contract(min = 0)]
    pub max_rounds: Option<i64>,
}

#[contract]
pub enum RoutingMode {
    Explicit,
    Project,
    Policy,
    Inherited,
    Auto,
    Off,
    Fallback,
}

#[contract]
pub enum RoutedBy {
    Explicit,
    Project,
    Jev,
    Off,
    Fallback,
    Default,
}

#[contract]
pub struct RoutingDecided {
    #[contract(id)]
    pub task_id: String,
    #[contract(default)]
    pub model_reason: String,
    pub mode: Option<RoutingMode>,
    pub routed_by: Option<RoutedBy>,
    #[contract(default)]
    pub fallback: bool,
    #[contract(nullable, default)]
    pub fallback_reason: Option<String>,
    #[contract(min = 0, max = 1, nullable, default)]
    pub confidence: Option<f64>,
    pub adapter: String,
    pub model: String,
    pub policy: String,
    #[contract(default)]
    pub reasons: Vec<String>,
    #[contract(default)]
    pub overridden: bool,
    pub policy_id: Option<String>,
    pub policy_name: Option<String>,
    pub policy_version: Option<f64>,
    pub node_path: Option<Vec<String>>,
}

#[contract]
pub struct ApprovalRequested {
    #[contract(id)]
    pub approval_id: String,
    /// The run this approval gates, when it gates one.
    #[contract(id)]
    pub run_id: Option<String>,
    pub action: String,
    pub title: String,
    #[contract(default)]
    pub detail: String,
    #[contract(default = Severity::Normal)]
    pub severity: Severity,
    #[contract(default)]
    pub scope: Map<String, Value>,
}

#[contract]
pub enum ApprovalDecision {
    Approved,
    Denied,
}

#[contract]
pub struct ApprovalResolved {
    #[contract(id)]
    pub approval_id: String,
    pub decision: ApprovalDecision,
    pub note: Option<String>,
    /// Nobody declined it: the run no longer needs an answer.
    pub withdrawn: Option<bool>,
    /// The "always allow" rule stored with this decision.
    pub rule: Option<String>,
    /// The option chosen on a discovery choice or an agent's question (1-based).
    #[contract(min = 1)]
    pub option: Option<i64>,
    /// The title of that option.
    pub answer: Option<String>,
}

#[contract]
pub struct SessionStarted {
    #[contract(id)]
    pub run_id: String,
    /// Harness-native conversation id, resumable on the same adapter.
    #[contract(min = 1)]
    pub session_id: String,
    #[contract(default = true)]
    pub resumable: bool,
    #[contract(default)]
    pub resumed: bool,
}

#[contract]
pub struct RunQueued {
    #[contract(id)]
    pub run_id: String,
    #[contract(id)]
    pub task_id: String,
    #[contract(default = 1.0)]
    pub attempt: f64,
    pub adapter: String,
    pub model: String,
}

#[contract]
pub struct RunLeased {
    #[contract(id)]
    pub run_id: String,
    #[contract(id)]
    pub runtime_id: String,
    pub epoch: f64,
    pub branch: String,
    pub worktree: String,
}

#[contract]
pub struct RunStarted {
    #[contract(id)]
    pub run_id: String,
    pub adapter: String,
    pub model: String,
    /// The exact base commit fetched before the harness started.
    #[contract(nullable, default)]
    pub base_sha: Option<String>,
    /// The ref that commit was read from (`refs/remotes/origin/<base>`).
    #[contract(default)]
    pub base_ref: String,
}

#[contract]
pub struct RunProgress {
    #[contract(id)]
    pub run_id: String,
    pub message: String,
    pub step: Option<f64>,
    pub total: Option<f64>,
    /// The computer switch whose work the worker has restored.
    pub landed: Option<String>,
}

/// The run's whole plan, after each change to it.
#[contract]
pub struct RunSteps {
    #[contract(id)]
    pub run_id: String,
    #[contract(max = MAX_RUN_STEPS)]
    pub steps: Vec<RunStep>,
}

/// Harness reasoning, kept apart from the user-facing answer.
#[contract]
pub struct AgentThinking {
    #[contract(id)]
    pub run_id: String,
    pub text: String,
}

#[contract]
pub struct AgentMessage {
    /// Imported history predates any run, so the id may be absent.
    #[contract(id)]
    pub run_id: Option<String>,
    pub text: String,
    #[contract(default)]
    pub r#final: bool,
    pub partial: Option<bool>,
}

/// A screenshot the agent published while it worked: a reference only.
#[contract]
pub struct AgentImage {
    #[contract(id)]
    pub run_id: String,
    pub image: ImageOutput,
    #[contract(default = "agent")]
    pub source: String,
}

/// The agent could not capture a screenshot of a visual change.
#[contract]
pub struct AgentImageMissing {
    #[contract(id)]
    pub run_id: String,
    pub reason: String,
}

/// What one tool call changed in a file: `file.changed`'s counts plus the unified diff.
#[contract]
pub struct ToolEdit {
    pub path: String,
    #[contract(default)]
    pub additions: f64,
    #[contract(default)]
    pub deletions: f64,
    #[contract(default)]
    pub diff: String,
}

/// 1-based, inclusive line numbers.
#[contract]
pub struct LineRange {
    pub start: f64,
    pub end: f64,
}

#[contract]
pub enum ToolCallPhase {
    Started,
    Completed,
}

#[contract]
pub struct ToolCall {
    #[contract(id)]
    pub run_id: String,
    pub name: String,
    #[contract(default)]
    pub args: Map<String, Value>,
    #[contract(default = true)]
    pub ok: bool,
    #[contract(default)]
    pub output: String,
    /// Shared by a call's `started` event and its `completed` one.
    pub call_id: Option<String>,
    /// Absent on events that predate pairing, whose empty `output` may mean "not recorded".
    pub phase: Option<ToolCallPhase>,
    pub duration_ms: Option<f64>,
    pub exit_code: Option<f64>,
    /// The lines a file read returned.
    pub range: Option<LineRange>,
    pub edit: Option<ToolEdit>,
}

#[contract]
pub struct FileChanged {
    #[contract(id)]
    pub run_id: String,
    pub path: String,
    #[contract(default)]
    pub additions: f64,
    #[contract(default)]
    pub deletions: f64,
}

#[contract]
pub struct GitCommit {
    #[contract(id)]
    pub run_id: String,
    pub sha: String,
    pub subject: String,
    pub branch: String,
}

#[contract]
pub enum TestStatus {
    Passed,
    Failed,
    Skipped,
}

#[contract]
pub struct TestResult {
    #[contract(id)]
    pub run_id: String,
    pub name: String,
    pub status: TestStatus,
    #[contract(default)]
    pub detail: String,
}

#[contract]
pub struct RunCompleted {
    #[contract(id)]
    pub run_id: String,
    #[contract(default)]
    pub summary: String,
    pub diffstat: Option<Diffstat>,
    /// What the whole branch changed against its base when the run finished.
    pub branch_diffstat: Option<Diffstat>,
    /// Screenshots the run published.
    #[contract(default)]
    pub images: Vec<ImageOutput>,
    /// Absent for runs without a repository diff.
    pub visual_evidence: Option<VisualEvidence>,
    /// Optional recommendations the engineer left at sign-off; not blockers.
    pub follow_ups: Option<Vec<String>>,
}

#[contract]
pub struct RunFailed {
    #[contract(id)]
    pub run_id: String,
    pub error: String,
}

#[contract]
pub struct RunStalled {
    #[contract(id)]
    pub run_id: String,
    #[contract(default = "lease expired")]
    pub reason: String,
}

#[contract]
pub struct RunInterrupted {
    #[contract(id)]
    pub run_id: String,
    #[contract(default)]
    pub reason: String,
    /// False when the recovery budget is spent and the run is parked instead.
    #[contract(default = true)]
    pub recoverable: bool,
    #[contract(default)]
    pub recoveries: i64,
    #[contract(default)]
    pub max_recoveries: i64,
    /// The worktree and branch the resumed run must keep using.
    #[contract(default)]
    pub branch: String,
    #[contract(default)]
    pub worktree: String,
    /// Where the run can safely continue from, in words.
    #[contract(default)]
    pub safe_point: String,
    #[contract(default)]
    pub steps_done: i64,
    #[contract(default)]
    pub steps_total: i64,
    /// The worker still holds the lease and may carry on.
    #[contract(default)]
    pub lease_kept: bool,
}

#[contract]
pub struct RunResumed {
    #[contract(id)]
    pub run_id: String,
    #[contract(default)]
    pub reason: String,
    #[contract(default)]
    pub runtime_id: String,
    #[contract(default)]
    pub epoch: i64,
    #[contract(default)]
    pub recovery: i64,
    #[contract(default)]
    pub max_recoveries: i64,
    #[contract(default)]
    pub branch: String,
    #[contract(default)]
    pub worktree: String,
    #[contract(default)]
    pub safe_point: String,
}

#[contract]
pub struct RunPaused {
    #[contract(id)]
    pub run_id: String,
    #[contract(default)]
    pub reason: String,
    #[contract(default)]
    pub limit: String,
    #[contract(nullable, default)]
    pub resets_at: Option<String>,
    #[contract(nullable, default)]
    pub resume_at: Option<String>,
    #[contract(default)]
    pub auto_continue: bool,
    #[contract(default)]
    pub continues: i64,
    #[contract(default)]
    pub max_continues: i64,
}

#[contract]
pub struct RunContinued {
    #[contract(id)]
    pub run_id: String,
    #[contract(id)]
    pub next_run_id: String,
    #[contract(default)]
    pub automatic: bool,
    #[contract(default)]
    pub reason: String,
}

#[contract]
pub struct UserMessage {
    #[contract(id)]
    pub run_id: Option<String>,
    pub text: String,
    #[contract(default)]
    pub attachments: Vec<AttachmentRef>,
    /// Another agent wrote it (`agent_threads`), not the user.
    pub from: Option<AgentAuthorInput>,
    /// It is that agent's question in an agent-to-agent thread; the transcript shows one line for it.
    pub agent_thread: Option<AgentThreadRef>,
}

#[contract]
pub struct RunCancelled {
    #[contract(id)]
    pub run_id: String,
    #[contract(default)]
    pub reason: String,
}

/// A steering message stopped the run; the worker's completion records how it ended.
#[contract]
pub struct RunStopRequested {
    #[contract(id)]
    pub run_id: String,
}

/// The run's stored status when it began to be derived from the log.
#[contract]
pub struct RunStatusBaselined {
    #[contract(id)]
    pub run_id: String,
    pub status: String,
}

#[contract]
pub struct WorkstreamIntegrated {
    pub branch: String,
    #[contract(default)]
    pub sha: String,
}

#[contract]
pub struct WorkstreamArchiveChange {
    pub reason: Option<String>,
}

/// Commits that did not reach the remote exist only in this runtime's checkout.
#[contract]
pub struct WorkstreamUnpushedHeld {
    #[contract(id)]
    pub runtime_id: String,
    pub runtime_name: String,
    pub sha: String,
    pub refused: Option<UnpushedRefused>,
}

#[contract]
pub struct UnpushedRefused {
    pub kind: PushRefusalKind,
}

#[contract]
pub enum UnpushedCleared {
    Pushed,
    Discarded,
    /// The run that has them moved to another computer, and they went along.
    Moved,
}

#[contract]
pub struct WorkstreamUnpushedCleared {
    pub reason: UnpushedCleared,
    #[contract(default)]
    pub runtime_name: String,
    #[contract(default)]
    pub sha: String,
}

/// The first claim chose where the workstream's checkout lives.
#[contract]
pub struct WorkstreamWorkspaceChosen {
    pub mode: WorkspaceMode,
}

/// The mirror is ready; a new branch records its fork point.
#[contract]
pub struct WorkstreamWorkspacePrepared {
    #[contract(nullable, default)]
    pub branch_base_sha: Option<String>,
}

/// Preparing the mirror failed; the next claim chooses the mode again.
#[contract]
pub struct WorkstreamWorkspaceFailed {
    #[contract(default)]
    pub error: String,
}

/// The branch is on the forge at this commit, as the worker pushed it.
#[contract]
pub struct GitPushed {
    #[contract(id)]
    pub run_id: Option<String>,
    pub sha: String,
}

/// The forge's change request as last read.
#[contract]
pub struct ChangeObserved {
    pub status: Map<String, Value>,
}

/// The branch's CI as last read; appended only when it changed.
#[contract]
pub struct CiObserved {
    pub state: String,
    #[contract(nullable, default)]
    pub status: Option<String>,
    #[contract(nullable, default)]
    pub conclusion: Option<String>,
    #[contract(nullable, default)]
    pub verified_at: Option<String>,
    /// The newest commit's runs, one each; absent from a reading made before they were kept.
    #[contract(optional)]
    pub checks: Option<Vec<CiCheckState>>,
}

/// Unpushed commits as a baseline records them.
#[contract]
pub struct BaselineUnpushed {
    #[contract(id)]
    pub runtime_id: String,
    pub runtime_name: String,
    pub sha: String,
    #[contract(nullable)]
    pub refused: Option<PushRefusalKind>,
}

/// The stored state when the workstream began to be derived from the log.
#[contract]
pub struct WorkstreamStateBaselined {
    #[contract(nullable)]
    pub head_sha: Option<String>,
    #[contract(nullable)]
    pub pr_status: Option<Map<String, Value>>,
    #[contract(nullable)]
    pub unpushed: Option<BaselineUnpushed>,
    #[contract(nullable)]
    pub branch_base_sha: Option<String>,
    pub repo_ready: bool,
    #[contract(nullable)]
    pub workspace_mode: Option<WorkspaceMode>,
}

#[contract]
pub struct ChangeRequested {
    #[contract(id)]
    pub run_id: String,
    pub title: String,
    #[contract(default)]
    pub body: String,
    #[contract(default)]
    pub draft: bool,
    /// Optional recommendations beyond this change; shown on the task.
    pub follow_ups: Option<Vec<String>>,
}

#[contract]
pub struct ChangeOpened {
    pub provider: String,
    pub number: f64,
    pub url: String,
    pub head: String,
    pub base: String,
}

#[contract]
pub struct ChangeReady {
    pub provider: String,
    pub number: f64,
    pub url: String,
}

#[contract]
pub struct ChangeFailed {
    #[contract(id)]
    pub run_id: String,
    pub error: String,
    /// The platform opened the change without an explicit agent request.
    #[contract(default)]
    pub automatic: bool,
}

#[contract]
pub struct AttentionResolved {
    pub dedupe_key: String,
    pub by: Option<String>,
}

/// The agent started watching a log or command on an investigation target.
#[contract]
pub struct InvestigateWatchStarted {
    #[contract(id)]
    pub run_id: String,
    #[contract(id)]
    pub watch_id: String,
    #[contract(id)]
    pub target_id: String,
    pub target: String,
    pub computer: String,
    /// What is watched, as the bar names it.
    pub stream: String,
}

#[contract]
pub struct InvestigateWatchStopped {
    #[contract(id)]
    pub run_id: String,
    #[contract(id)]
    pub watch_id: String,
    #[contract(default)]
    pub stream: String,
    /// Why it stopped.
    #[contract(default)]
    pub reason: String,
}

/// A person approved a reviewed change, or asked for changes.
#[contract]
pub struct ReviewDecided {
    pub decision: PersonDecision,
    #[contract(default)]
    pub message: String,
    pub head: Option<String>,
    pub comments: Option<String>,
}

payloads! {
    EventPayload, schema: event_payload_schema, parse: parse_event_payload, unknown: "Unknown event type: {}",
    {
        "workstream.created" => WorkstreamCreated(WorkstreamCreated),
        "workstream.imported" => WorkstreamImported(WorkstreamImported),
        "task.created" => TaskCreated(TaskCreated),
        "project_task.started" => ProjectTaskStarted(ProjectTaskStarted),
        "discovery.recorded" => DiscoveryRecorded(DiscoveryRecorded),
        "discovery.decided" => DiscoveryDecided(DiscoveryDecided),
        "review.automated" => ReviewAutomated(ReviewAutomated),
        "review.decided" => ReviewDecided(ReviewDecided),
        "step.status" => StepStatus(StepStatus),
        "workflow.delivered" => WorkflowDelivered(WorkflowDelivered),
        "routing.decided" => RoutingDecided(RoutingDecided),
        "approval.requested" => ApprovalRequested(ApprovalRequested),
        "approval.resolved" => ApprovalResolved(ApprovalResolved),
        "session.started" => SessionStarted(SessionStarted),
        "run.queued" => RunQueued(RunQueued),
        "run.leased" => RunLeased(RunLeased),
        "run.started" => RunStarted(RunStarted),
        "run.progress" => RunProgress(RunProgress),
        "run.steps" => RunSteps(RunSteps),
        "agent.thinking" => AgentThinking(AgentThinking),
        "agent.message" => AgentMessage(AgentMessage),
        "agent.image" => AgentImage(AgentImage),
        "agent.image.missing" => AgentImageMissing(AgentImageMissing),
        "tool.call" => ToolCall(ToolCall),
        "file.changed" => FileChanged(FileChanged),
        "git.commit" => GitCommit(GitCommit),
        "test.result" => TestResult(TestResult),
        "run.completed" => RunCompleted(RunCompleted),
        "run.failed" => RunFailed(RunFailed),
        "run.stalled" => RunStalled(RunStalled),
        "run.interrupted" => RunInterrupted(RunInterrupted),
        "run.resumed" => RunResumed(RunResumed),
        "run.paused" => RunPaused(RunPaused),
        "run.continued" => RunContinued(RunContinued),
        "user.message" => UserMessage(UserMessage),
        "run.cancelled" => RunCancelled(RunCancelled),
        "run.stop.requested" => RunStopRequested(RunStopRequested),
        "run.status.baselined" => RunStatusBaselined(RunStatusBaselined),
        "workstream.integrated" => WorkstreamIntegrated(WorkstreamIntegrated),
        "workstream.archived" => WorkstreamArchived(WorkstreamArchiveChange),
        "workstream.unarchived" => WorkstreamUnarchived(WorkstreamArchiveChange),
        "workstream.unpushed.held" => WorkstreamUnpushedHeld(WorkstreamUnpushedHeld),
        "workstream.unpushed.cleared" => WorkstreamUnpushedCleared(WorkstreamUnpushedCleared),
        "workstream.workspace.chosen" => WorkstreamWorkspaceChosen(WorkstreamWorkspaceChosen),
        "workstream.workspace.prepared" => WorkstreamWorkspacePrepared(WorkstreamWorkspacePrepared),
        "workstream.workspace.failed" => WorkstreamWorkspaceFailed(WorkstreamWorkspaceFailed),
        "git.pushed" => GitPushed(GitPushed),
        "change.observed" => ChangeObserved(ChangeObserved),
        "ci.observed" => CiObserved(CiObserved),
        "workstream.state.baselined" => WorkstreamStateBaselined(WorkstreamStateBaselined),
        "change.requested" => ChangeRequested(ChangeRequested),
        "change.opened" => ChangeOpened(ChangeOpened),
        "change.ready" => ChangeReady(ChangeReady),
        "change.failed" => ChangeFailed(ChangeFailed),
        "attention.resolved" => AttentionResolved(AttentionResolved),
        "investigate.watch.started" => InvestigateWatchStarted(InvestigateWatchStarted),
        "investigate.watch.stopped" => InvestigateWatchStopped(InvestigateWatchStopped),
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventInput {
    #[serde(flatten)]
    pub event: EventPayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}


pub fn parse_event(kind: &str, payload: Option<&Value>) -> Result<EventPayload, crate::payloads::PayloadError> {
    parse_event_payload(kind, payload)
}

#[contract]
pub struct StoredEvent {
    pub seq: f64,
    #[contract(nullable)]
    pub workstream_id: Option<String>,
    #[contract(nullable)]
    pub run_id: Option<String>,
    #[contract(rename = "type")]
    pub kind: String,
    pub payload: Map<String, Value>,
    pub actor_id: String,
    pub created_at: String,
}

/// A page of one workstream's events (`GET /api/workstreams/:id/events`).
#[view]
pub struct WorkstreamEventPage {
    /// Oldest first, so a backwards page can be prepended as-is.
    pub events: Vec<StoredEvent>,
    /// True when events older than `events[0]` still exist.
    pub has_more: bool,
}

pub const EVENT_TEXT_LIMITS: &[(&str, &[(&str, usize)])] = &[
    ("task.created", &[("objective", 1_000_000)]),
    ("project_task.started", &[("message", 2_000)]),
    ("discovery.recorded", &[("message", 16_000)]),
    ("discovery.decided", &[("message", 8_000)]),
    ("review.automated", &[("message", 8_000)]),
    ("review.decided", &[("message", 8_000), ("comments", 20_000)]),
    ("step.status", &[("message", 16_000)]),
    ("workflow.delivered", &[("message", 4_000)]),
    ("workstream.created", &[("goal", 1_000_000)]),
    ("user.message", &[("text", 1_000_000)]),
    ("agent.message", &[("text", 256_000)]),
    ("agent.thinking", &[("text", 32_000)]),
    ("tool.call", &[("output", 64_000)]),
    ("run.progress", &[("message", 8_000)]),
    ("run.completed", &[("summary", 16_000)]),
    ("run.cancelled", &[("reason", 8_000)]),
    ("run.failed", &[("error", 16_000)]),
    ("run.stalled", &[("reason", 8_000)]),
    ("run.interrupted", &[("reason", 8_000), ("safePoint", 8_000)]),
    ("run.resumed", &[("reason", 8_000), ("safePoint", 8_000)]),
    ("run.paused", &[("reason", 8_000)]),
    ("run.continued", &[("reason", 8_000)]),
    ("approval.requested", &[("title", 2_000), ("detail", 16_000)]),
    ("test.result", &[("detail", 8_000)]),
    ("change.requested", &[("body", 64_000)]),
    ("change.failed", &[("error", 16_000)]),
];

fn event_text_limits(kind: &str) -> &'static [(&'static str, usize)] {
    EVENT_TEXT_LIMITS.iter().find(|(name, _)| *name == kind).map(|(_, limits)| *limits).unwrap_or(&[])
}

const TOOL_ARGS_TEXT_LIMIT: usize = 8_000;
const TOOL_ARGS_TOTAL_LIMIT: usize = 64_000;

/// Cap a string while keeping both ends, counted in UTF-16 units.
pub fn cap_event_text(value: &str, max: usize) -> String {
    let length = crate::js::length(value);
    if length <= max {
        return value.to_string();
    }
    let omitted = length - max;
    let head = (max as f64 * 0.7).floor() as usize;
    let tail = max.saturating_sub(head);
    let end = if tail > 0 { crate::js::slice(value, length - tail, length) } else { String::new() };
    format!("{}\n… [{omitted} characters truncated] …\n{end}", crate::js::slice(value, 0, head))
}

fn cap_deep_strings(value: &Value, max: usize, depth: usize) -> Value {
    match value {
        Value::String(text) => Value::String(cap_event_text(text, max)),
        Value::Array(items) => Value::Array(items.iter().map(|item| cap_deep_strings(item, max, depth + 1)).collect()),
        Value::Object(map) if depth < 6 => {
            Value::Object(map.iter().map(|(key, item)| (key.clone(), cap_deep_strings(item, max, depth + 1))).collect())
        }
        other => other.clone(),
    }
}

fn json_length(value: &Value) -> usize {
    crate::js::length(&serde_json::to_string(value).unwrap_or_default())
}

fn cap_tool_args(value: &Value) -> Value {
    if !value.is_object() && !value.is_array() {
        return value.clone();
    }
    if json_length(value) <= TOOL_ARGS_TEXT_LIMIT {
        return value.clone();
    }
    let capped = cap_deep_strings(value, TOOL_ARGS_TEXT_LIMIT, 0);
    if json_length(&capped) <= TOOL_ARGS_TOTAL_LIMIT {
        return capped;
    }
    let keys: Vec<Value> = match &capped {
        Value::Object(map) => map.keys().take(20).map(|key| Value::String(key.clone())).collect(),
        Value::Array(items) => (0..items.len().min(20)).map(|index| Value::String(index.to_string())).collect(),
        _ => Vec::new(),
    };
    serde_json::json!({ "truncated": true, "keys": keys })
}

pub fn cap_event_payload(kind: &str, payload: &Map<String, Value>) -> Map<String, Value> {
    let limits = event_text_limits(kind);
    let tool = kind == "tool.call";
    if limits.is_empty() && !tool {
        return payload.clone();
    }
    let mut next = payload.clone();
    for (field, max) in limits {
        if let Some(Value::String(text)) = next.get(*field) {
            let capped = cap_event_text(text, *max);
            if capped != *text {
                next.insert((*field).to_string(), Value::String(capped));
            }
        }
    }
    if tool {
        if let Some(args) = next.get("args") {
            let capped = cap_tool_args(args);
            next.insert("args".to_string(), capped);
        }
        let max = limits.iter().find(|(field, _)| *field == "output").map_or(usize::MAX, |(_, max)| *max);
        if let Some(Value::String(diff)) = next.get_mut("edit").and_then(|edit| edit.get_mut("diff")) {
            *diff = cap_event_text(diff, max);
        }
    }
    next
}

pub fn cap_stored_event(event: &StoredEvent) -> StoredEvent {
    StoredEvent { payload: cap_event_payload(&event.kind, &event.payload), ..event.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn long_text_keeps_both_ends() {
        let text = format!("{}{}", "a".repeat(10), "z".repeat(10));
        assert_eq!(cap_event_text(&text, 10), "aaaaaaa\n… [10 characters truncated] …\nzzz");
        assert_eq!(cap_event_text("short", 10), "short");
    }

    #[test]
    fn tool_args_are_bounded() {
        let payload = json!({ "runId": "r", "name": "Write", "args": { "content": "x".repeat(9_000) } });
        let capped = cap_event_payload("tool.call", payload.as_object().unwrap());
        let content = capped["args"]["content"].as_str().unwrap();
        assert!(content.contains("characters truncated"));
        assert!(crate::js::length(content) < 9_000);
    }

    #[test]
    fn a_tool_diff_is_bounded_like_its_output() {
        let payload = json!({ "runId": "r", "name": "Edit", "edit": { "path": "a.rs", "diff": "x".repeat(70_000) } });
        let capped = cap_event_payload("tool.call", payload.as_object().unwrap());
        let diff = capped["edit"]["diff"].as_str().unwrap();
        assert!(diff.contains("characters truncated"));
        assert!(crate::js::length(diff) < 65_000);
        assert_eq!(capped["edit"]["path"], "a.rs");
    }

    #[test]
    fn a_tool_call_parses_with_and_without_the_pairing_fields() {
        let old = parse_event("tool.call", Some(&json!({ "runId": "r", "name": "Read" }))).unwrap();
        let EventPayload::ToolCall(old) = old else { panic!("a tool call") };
        assert_eq!((old.call_id, old.phase, old.duration_ms, old.range), (None, None, None, None));
        let new = parse_event(
            "tool.call",
            Some(&json!({
                "runId": "r", "name": "Bash", "callId": "c1", "phase": "completed", "durationMs": 8000, "exitCode": 0,
                "range": { "start": 84, "end": 91 }, "edit": { "path": "a.rs", "additions": 2, "deletions": 1 },
            })),
        )
        .unwrap();
        let EventPayload::ToolCall(new) = new else { panic!("a tool call") };
        assert_eq!(new.phase, Some(ToolCallPhase::Completed));
        assert_eq!(new.exit_code, Some(0.0));
        assert_eq!(new.range, Some(LineRange { start: 84.0, end: 91.0 }));
        assert_eq!(new.edit.unwrap().diff, "");
    }

    #[test]
    fn events_parse_by_type() {
        let event = parse_event("run.stalled", Some(&json!({ "runId": "r1" }))).unwrap();
        assert_eq!(event, EventPayload::RunStalled(RunStalled { run_id: "r1".into(), reason: "lease expired".into() }));
        assert_eq!(parse_event("nope", None).unwrap_err().message(), "Unknown event type: nope");
        let input: EventInput = serde_json::from_value(json!({ "type": "run.failed", "payload": { "runId": "r", "error": "x" }, "runId": "r" })).unwrap();
        assert_eq!(input.event.kind(), "run.failed");
        assert_eq!(input.run_id.as_deref(), Some("r"));
    }
}
