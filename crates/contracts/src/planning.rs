use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::delegations::{UpdateAuthor, MAX_UPDATE_TEXT};
use crate::discovery::DiscoveryPackageInput;
use crate::domain::{InitialTaskStatus, ProjectNoteStatus, ProjectTaskStatus, Risk};
use crate::events::DiscoveryDecisionKind;
use crate::schema::{Issue, PathSegment};
use crate::views::ProjectNoteTicketLink;
use crate::{contract, view};

#[contract(derive(Default))]
pub enum PlanningAutonomy {
    #[default]
    Review,
    Board,
    Delegate,
}

#[contract]
pub struct PlanningSettings {
    #[contract(default)]
    pub autonomy: PlanningAutonomy,
    #[contract(max = 80)]
    pub worker_adapter: Option<String>,
    #[contract(max = 160)]
    pub worker_model: Option<String>,
    #[contract(max = 80)]
    pub adapter: Option<String>,
    #[contract(max = 160)]
    pub model: Option<String>,
    #[contract(max = 6000)]
    pub instructions: Option<String>,
    /// Unused; kept so saved settings still parse.
    #[contract(min = 1, max = 8, default = 2)]
    pub max_workers: i64,
    #[contract(default = true)]
    pub auto_continue: bool,
}

#[contract]
pub enum PlanningPanel {
    Plan,
    Board,
    Workers,
    Task,
    Decision,
}

fn focus_needs_task(value: &Value) -> Vec<Issue> {
    let panel = value.get("panel").and_then(Value::as_str);
    let has_task = value.get("taskId").and_then(Value::as_str).is_some_and(|task| !task.is_empty());
    if panel == Some("task") && !has_task {
        vec![Issue::custom(Vec::new(), "A task panel requires taskId")]
    } else {
        Vec::new()
    }
}

#[contract(refine = focus_needs_task)]
pub struct PlanningFocus {
    pub panel: PlanningPanel,
    #[contract(min = 1, max = 120)]
    pub task_id: Option<String>,
    #[contract(min = 1, max = 120)]
    pub workstream_id: Option<String>,
    #[contract(min = 1, max = 120)]
    pub action_id: Option<String>,
    #[contract(trim, min = 1, max = 500)]
    pub reason: String,
}

/// The design decision a PM records while planning a ticket.
#[contract]
pub enum DesignDecision {
    Required,
    NotRequired,
}

pub const DESIGN_DECISION_HEADING: &str = "## Design decision";
pub const DESIGN_DECISION_MAX_REASON: usize = 2000;

pub fn design_decision_note(decision: DesignDecision, reason: &str) -> String {
    let verdict = match decision {
        DesignDecision::Required => "Required",
        DesignDecision::NotRequired => "Not required",
    };
    [DESIGN_DECISION_HEADING, "", &format!("{verdict} — {}", crate::js::trim(reason))].join("\n")
}

pub fn with_design_decision(objective: &str, decision: DesignDecision, reason: &str) -> String {
    static SECTION: OnceLock<Regex> = OnceLock::new();
    let section = SECTION.get_or_init(|| Regex::new(r"(?:^|\n\n)## Design decision\n[\s\S]*$").unwrap());
    let stripped = section.replace(objective, "");
    let base = crate::js::trim(&stripped);
    let note = design_decision_note(decision, reason);
    if base.is_empty() {
        note
    } else {
        format!("{base}\n\n{note}")
    }
}

fn validate_design_decision(value: &Value) -> Vec<Issue> {
    let Some(object) = value.as_object() else { return Vec::new() };
    if !object.contains_key("designDecision") {
        return Vec::new();
    }
    let mut issues = Vec::new();
    if object.get("designDecision").and_then(Value::as_str).is_none_or(str::is_empty) {
        issues.push(Issue::custom(
            vec![PathSegment::from("designDecision")],
            "A design decision is required when a reason is recorded.",
        ));
    }
    let reason = object.get("designReason").and_then(Value::as_str).map(crate::js::trim).unwrap_or_default();
    if reason.is_empty() {
        issues.push(Issue::custom(vec![PathSegment::from("designReason")], "Explain why design is or is not required."));
    }
    issues
}

#[contract]
pub struct CreateTaskAction {
    #[contract(trim, min = 1, max = 300)]
    pub title: String,
    #[contract(max = 30000, default)]
    pub objective: String,
    #[contract(default = InitialTaskStatus::Backlog)]
    pub status: InitialTaskStatus,
    #[contract(trim, min = 1, max = 64)]
    pub application_id: Option<String>,
    pub design_decision: Option<DesignDecision>,
    #[contract(trim, min = 1, max = DESIGN_DECISION_MAX_REASON)]
    pub design_reason: Option<String>,
    /// What the computer must have, such as `macos` or `xcode>=16`; the run waits for one that does.
    #[contract(max = 20)]
    pub needs: Option<Vec<String>>,
}

#[contract]
pub struct UpdateTaskAction {
    #[contract(id)]
    pub task_id: String,
    #[contract(trim, min = 1, max = 300)]
    pub title: Option<String>,
    #[contract(max = 30000)]
    pub objective: Option<String>,
    pub status: Option<ProjectTaskStatus>,
    #[contract(trim, min = 1, max = 64)]
    pub application_id: Option<Option<String>>,
    pub design_decision: Option<DesignDecision>,
    #[contract(trim, min = 1, max = DESIGN_DECISION_MAX_REASON)]
    pub design_reason: Option<String>,
    /// What the computer must have, such as `macos` or `xcode>=16`; the run waits for one that does.
    #[contract(max = 20)]
    pub needs: Option<Vec<String>>,
}

#[contract]
pub struct DelegateAction {
    #[contract(id)]
    pub task_id: String,
    #[contract(trim, min = 1, max = 30000)]
    pub objective: String,
    /// Constraints the user stated, each quoted exactly; carried verbatim
    /// into the worker's brief, and discovery marks an approach that breaks one.
    #[contract(max = 10, items(trim, min = 1, max = 1000), default)]
    pub constraints: Vec<String>,
    pub repo_id: Option<String>,
    #[contract(default = Risk::Low)]
    pub risk: Risk,
    /// Explicit worker harness/account/model; omitted means the ticket's saved choice, then the
    /// project's worker default. `model` and `profile_id` need `adapter`.
    #[contract(trim, min = 1, max = 80)]
    pub adapter: Option<String>,
    #[contract(trim, min = 1, max = 160)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 120)]
    pub profile_id: Option<String>,
    /// What the computer must have, such as `macos` or `xcode>=16`; the run waits for one that does.
    #[contract(max = 20)]
    pub needs: Option<Vec<String>>,
}

#[contract(derive(Default))]
pub enum RefineIntent {
    #[default]
    Create,
    Update,
}

/// One high-level ticket proposed from one rough note in a refinement session.
#[contract]
pub struct RefineNoteAction {
    #[contract(id)]
    pub session_id: String,
    #[contract(id)]
    pub note_id: String,
    #[contract(default)]
    pub intent: RefineIntent,
    /// Required for an update proposal; must be linked to the source note.
    #[contract(id)]
    pub target_task_id: Option<String>,
    #[contract(trim, min(1, "A ticket title is required"), max = 300)]
    pub title: String,
    #[contract(trim, min(1, "An outcome is required"), max = 30000)]
    pub outcome: String,
    #[contract(trim, min(1, "Boundaries are required"), max = 30000)]
    pub boundaries: String,
    #[contract(trim, min(1, "Acceptance criteria are required"), max = 30000)]
    pub acceptance_criteria: String,
    #[contract(default = InitialTaskStatus::Backlog)]
    pub status: InitialTaskStatus,
    pub design_decision: Option<DesignDecision>,
    #[contract(trim, min = 1, max = DESIGN_DECISION_MAX_REASON)]
    pub design_reason: Option<String>,
}

#[contract]
pub enum RepositoryVisibility {
    Private,
    Public,
}

/// Link a repository the project's connected forge account can already see.
#[contract]
pub struct AddRepositoryAction {
    #[contract(trim, min = 1, max = 80)]
    pub forge: String,
    #[contract(trim, min = 1, max = 200)]
    pub full_name: String,
    #[contract(trim, min = 1, max = 200)]
    pub name: Option<String>,
    #[contract(trim, min = 1, max = 500)]
    pub remote_url: Option<String>,
    #[contract(trim, min = 1, max = 200)]
    pub default_branch: Option<String>,
    pub visibility: Option<RepositoryVisibility>,
}

pub const PLAYBOOK_MAX_COMMAND: usize = 2_000;
pub const PLAYBOOK_MAX_PROSE: usize = 20_000;

/// Save entries of the project playbook, the same settings field the playbook editor saves. Only the entries given
/// change. An entry the user wrote by hand waits for approval before it is replaced. Credential values are refused.
#[contract]
pub struct SavePlaybookAction {
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_PROSE)]
    pub toolchains: Option<String>,
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub setup: Option<String>,
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub run: Option<String>,
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub run_fake: Option<String>,
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub run_real: Option<String>,
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub build: Option<String>,
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub test: Option<String>,
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub capture: Option<String>,
    /// What the computer must have, one rule a line: `docker` for all work, `apps/ios/** -> macos, xcode>=16` for a folder.
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_COMMAND)]
    pub needs: Option<String>,
    /// Conventions, secrets handling, cost and legal rules every agent follows.
    #[contract(trim, min = 1, max = PLAYBOOK_MAX_PROSE)]
    pub rules: Option<String>,
    /// Filled when it is proposed: the entries the user wrote by hand that this would replace.
    #[contract(max = 16, items(max = 40))]
    pub overwrites: Option<Vec<String>>,
    /// Filled when it is proposed: what those entries say now, so the card shows what would be replaced.
    #[contract(max = 16)]
    pub replaced: Option<Vec<PlaybookReplaced>>,
}

/// One hand-written playbook entry and its current text.
#[contract]
pub struct PlaybookReplaced {
    #[contract(max = 40)]
    pub field: String,
    #[contract(max = PLAYBOOK_MAX_PROSE)]
    pub text: String,
}

/// Add, rename, relink or remove an application; linking a repository or removing one always waits for approval.
#[contract]
pub struct SaveApplicationAction {
    #[contract(trim, min = 1, max = 64)]
    pub application_id: Option<String>,
    #[contract(trim, min = 1, max = crate::applications::APPLICATION_NAME_MAX)]
    pub name: Option<String>,
    #[contract(trim, min = 1, max = 64)]
    pub repo_id: Option<Option<String>>,
    pub remove: Option<bool>,
    #[contract(max = crate::applications::APPLICATION_NAME_MAX)]
    pub application_name: Option<String>,
    #[contract(max = 200)]
    pub repo_name: Option<String>,
}

/// Create a new repository on the connected forge account, then link it.
#[contract]
pub struct CreateRepositoryAction {
    #[contract(trim, min = 1, max = 80)]
    pub forge: String,
    #[contract(trim, min = 1, max = 100)]
    pub owner: Option<String>,
    #[contract(trim, min = 1, max = 100)]
    pub name: String,
    pub visibility: RepositoryVisibility,
    #[contract(trim, min = 1, max = 350)]
    pub description: Option<String>,
}

/// Archive, unarchive, stop, retry or fix conflicts on a workstream, as its header control does.
#[contract]
pub struct WorkstreamTargetAction {
    #[contract(id)]
    pub workstream_id: String,
    #[contract(max = 300)]
    pub workstream_title: Option<String>,
}

/// Continue in a new workstream seeded with this one's transcript; the source
/// is archived. Omitted harness, model or account keeps the last run's.
#[contract]
pub struct ForkWorkstreamAction {
    #[contract(id)]
    pub workstream_id: String,
    #[contract(max = 300)]
    pub workstream_title: Option<String>,
    #[contract(trim, min = 1, max = 80)]
    pub adapter: Option<String>,
    #[contract(trim, min = 1, max = 160)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 120)]
    pub profile_id: Option<String>,
}

/// Reply in one of the project's workstreams, delivered like a typed message.
/// It never resolves a tool approval.
#[contract]
pub struct MessageWorkstreamAction {
    #[contract(id)]
    pub workstream_id: String,
    #[contract(max = 300)]
    pub workstream_title: Option<String>,
    #[contract(trim, min = 1, max = 30000)]
    pub text: String,
}

/// Start an investigation engineer for evidence the PM cannot get itself; its findings
/// return to the PM's conversation as a message that starts a turn.
#[contract]
pub struct StartInvestigationAction {
    #[contract(trim, min = 1, max = 20000)]
    pub question: String,
    /// Where to look and what is out of bounds.
    #[contract(trim, min = 1, max = 10000)]
    pub scope: Option<String>,
    /// A short name for the workstream; derived from the question when omitted.
    #[contract(trim, min = 1, max = 300)]
    pub title: Option<String>,
    /// The computer (name or id) to run on, when the evidence needs a tool or
    /// login only that computer has (a cloud CLI, say). Default: any computer.
    #[contract(trim, min = 1, max = 200)]
    pub computer: Option<String>,
    /// Filled by the control plane from `computer`.
    #[contract(min = 1, max = 120)]
    pub runtime_id: Option<String>,
    /// Explicit harness, model and account; omitted means the project's worker default, then normal
    /// routing. `model` and `profile_id` need `adapter`.
    #[contract(trim, min = 1, max = 80)]
    pub adapter: Option<String>,
    #[contract(trim, min = 1, max = 160)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 120)]
    pub profile_id: Option<String>,
}

/// Resolve an open discovery: split the ticket or accept the risk and continue.
#[contract]
pub struct DecideDiscoveryAction {
    #[contract(id)]
    pub task_id: String,
    pub decision: DiscoveryDecisionKind,
    /// For a split: the packages to create. Empty means the suggested ones.
    #[contract(max = 8, default)]
    pub packages: Vec<DiscoveryPackageInput>,
    #[contract(max = 300)]
    pub task_title: Option<String>,
}

/// An action the PM proposes; nothing is applied until it is approved.
#[contract(tag = "kind", refine = validate_design_decision)]
pub enum PlanningActionInput {
    #[contract(rename = "create_task")]
    CreateTask(CreateTaskAction),
    #[contract(rename = "update_task")]
    UpdateTask(UpdateTaskAction),
    #[contract(rename = "delegate")]
    Delegate(DelegateAction),
    #[contract(rename = "add_repository")]
    AddRepository(AddRepositoryAction),
    #[contract(rename = "create_repository")]
    CreateRepository(CreateRepositoryAction),
    #[contract(rename = "save_application")]
    SaveApplication(SaveApplicationAction),
    #[contract(rename = "save_playbook")]
    SavePlaybook(SavePlaybookAction),
    #[contract(rename = "archive_workstream")]
    ArchiveWorkstream(WorkstreamTargetAction),
    #[contract(rename = "unarchive_workstream")]
    UnarchiveWorkstream(WorkstreamTargetAction),
    #[contract(rename = "stop_workstream")]
    StopWorkstream(WorkstreamTargetAction),
    #[contract(rename = "retry_workstream")]
    RetryWorkstream(WorkstreamTargetAction),
    #[contract(rename = "fork_workstream")]
    ForkWorkstream(ForkWorkstreamAction),
    #[contract(rename = "fix_workstream_conflicts")]
    FixWorkstreamConflicts(WorkstreamTargetAction),
    #[contract(rename = "message_workstream")]
    MessageWorkstream(MessageWorkstreamAction),
    #[contract(rename = "start_investigation")]
    StartInvestigation(StartInvestigationAction),
    #[contract(rename = "decide_discovery")]
    DecideDiscovery(DecideDiscoveryAction),
    #[contract(rename = "refine_note")]
    RefineNote(RefineNoteAction),
    #[contract(rename = "save_mcp")]
    SaveMcp(SaveMcpAction),
    #[contract(rename = "remove_mcp")]
    RemoveMcp(RemoveMcpAction),
}

/// Add (no `mcp_id`) or change one of the project's MCP servers: the same
/// configuration the MCPs tab saves. Credentials are never part of it.
#[contract]
pub struct SaveMcpAction {
    #[contract(min = 1)]
    pub mcp_id: Option<String>,
    #[contract(flatten)]
    pub fields: crate::project_mcps::ProjectMcpFields,
}

/// Remove one of the project's MCP servers; `mcp_name` is filled when it is proposed.
#[contract]
pub struct RemoveMcpAction {
    #[contract(min = 1)]
    pub mcp_id: String,
    #[contract(max = crate::project_mcps::PROJECT_MCP_NAME_MAX)]
    pub mcp_name: Option<String>,
}

/// The note fields a PM proposes as one high-level ticket.
#[contract]
pub struct RefineNoteProposal {
    #[contract(id)]
    pub note_id: String,
    #[contract(default)]
    pub intent: RefineIntent,
    #[contract(id)]
    pub target_task_id: Option<String>,
    #[contract(trim, min(1, "A ticket title is required"), max = 300)]
    pub title: String,
    #[contract(trim, min(1, "An outcome is required"), max = 30000)]
    pub outcome: String,
    #[contract(trim, min(1, "Boundaries are required"), max = 30000)]
    pub boundaries: String,
    #[contract(trim, min(1, "Acceptance criteria are required"), max = 30000)]
    pub acceptance_criteria: String,
    #[contract(default = InitialTaskStatus::Backlog)]
    pub status: InitialTaskStatus,
    /// Required for every new proposal; visible before approval.
    pub design_decision: DesignDecision,
    #[contract(trim, min(1, "Explain why design is or is not required"), max = DESIGN_DECISION_MAX_REASON)]
    pub design_reason: String,
}

pub fn refinement_ticket_objective(
    outcome: &str,
    boundaries: &str,
    acceptance_criteria: &str,
    design: Option<(DesignDecision, &str)>,
) -> String {
    let objective = [
        "## Outcome",
        crate::js::trim(outcome),
        "",
        "## Boundaries",
        crate::js::trim(boundaries),
        "",
        "## Acceptance criteria",
        crate::js::trim(acceptance_criteria),
    ]
    .join("\n");
    match design {
        Some((decision, reason)) if !reason.is_empty() => with_design_decision(&objective, decision, reason),
        _ => objective,
    }
}

/// Who originated a planning surface.
#[contract]
pub enum PlanningConversationKind {
    Pm,
    Mcp,
    Breakout,
    Canvas,
    Agent,
}

#[view]
pub struct PlanningConversation {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub updated_at: String,
    #[contract(optional)]
    pub kind: Option<PlanningConversationKind>,
}

/// `Closed`: every refinement session the breakout works is complete; a reply reopens them.
#[contract]
pub enum PlanningBreakoutStatus {
    Open,
    Closed,
    Returned,
}

#[contract]
pub struct BreakoutOpenInput {
    #[contract(trim, min(1, "Give the breakout a title"), max = 160)]
    pub title: String,
    #[contract(trim, min(1, "Describe the problem to focus on"), max = 10000)]
    pub problem: String,
}

#[contract]
pub struct BreakoutReturnInput {
    #[contract(trim, min(1, "Write a summary before returning findings"), max = 30000)]
    pub summary: String,
    #[contract(max = 100, items(min = 1, max = 120), default)]
    pub note_ids: Vec<String>,
    #[contract(max = 100, items(min = 1, max = 120), default)]
    pub action_ids: Vec<String>,
}

/// Findings for the PM from a breakout that stays open.
#[contract]
pub struct BreakoutUpdateInput {
    #[contract(trim, min(1, "Write the update"), max = MAX_UPDATE_TEXT)]
    pub summary: String,
    #[contract(max = 100, items(min = 1, max = 120), default)]
    pub note_ids: Vec<String>,
    #[contract(max = 100, items(min = 1, max = 120), default)]
    pub action_ids: Vec<String>,
    /// A repeat with the same key is the same update.
    #[contract(trim, min = 1, max = 200)]
    pub request_key: Option<String>,
}

/// An update a breakout sent to its PM thread.
#[view]
pub struct BreakoutUpdate {
    pub id: String,
    pub author: UpdateAuthor,
    pub summary: String,
    pub note_ids: Vec<String>,
    pub action_ids: Vec<String>,
    pub sent_at: String,
}

/// A second conversation inside the same project, opened from a PM thread.
#[view]
pub struct PlanningBreakout {
    pub id: String,
    pub project_id: String,
    pub parent_conversation_id: String,
    /// The PM thread title, so a breakout list never relies on the caller's cache.
    pub parent_conversation_title: String,
    pub conversation_id: String,
    pub title: String,
    pub problem: String,
    pub status: PlanningBreakoutStatus,
    pub summary: Option<String>,
    /// Notes selected in the return dialog; always in the project's note store.
    pub note_ids: Vec<String>,
    /// Pending ticket proposals selected in the return dialog; never auto-applied.
    pub action_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub returned_at: Option<String>,
    /// The updates it sent before it returned, newest first.
    #[contract(default)]
    pub updates: Vec<BreakoutUpdate>,
}

#[view]
pub struct PlanningEvent {
    pub seq: i64,
    pub turn_id: Option<String>,
    #[contract(rename = "type")]
    pub kind: String,
    pub payload: Map<String, Value>,
    pub created_at: String,
}

#[contract]
pub enum PlanningActorKind {
    Mcp,
    System,
}

/// A named external client that proposed an action.
#[view]
pub struct PlanningActor {
    pub kind: PlanningActorKind,
    pub id: String,
    pub name: String,
}

#[contract]
pub enum PlanningActionStatus {
    Pending,
    Applying,
    Applied,
    Failed,
    Dismissed,
    Superseded,
}

/// A superseded proposal is retained for audit, but is never live or approvable.
#[view]
pub struct PlanningAction {
    pub id: String,
    pub conversation_id: String,
    pub action: PlanningActionInput,
    pub reason: String,
    pub status: PlanningActionStatus,
    pub result: Option<Map<String, Value>>,
    pub created_at: String,
    #[contract(optional)]
    pub actor: Option<Option<PlanningActor>>,
}

#[contract]
pub enum PlanningTurnStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[view]
pub struct PlanningTurn {
    pub id: String,
    pub status: PlanningTurnStatus,
    pub adapter: String,
    pub model: String,
    pub error: Option<String>,
}

#[view]
pub struct PlanningPlan {
    pub body: String,
    pub revision: i64,
    pub updated_at: String,
}

#[view]
pub struct PlanningDetail {
    pub plan: Option<PlanningPlan>,
    pub conversation: PlanningConversation,
    pub events: Vec<PlanningEvent>,
    #[contract(optional)]
    pub has_more_events: Option<bool>,
    pub actions: Vec<PlanningAction>,
    pub refinements: Vec<NoteRefinementSession>,
    pub turn: Option<PlanningTurn>,
    pub settings: PlanningSettings,
    /// Set only when this conversation is a breakout.
    pub breakout: Option<PlanningBreakout>,
    /// Breakouts opened from this PM thread, so its links survive a reload.
    pub breakouts: Vec<PlanningBreakout>,
}

#[contract]
pub enum NoteRefinementState {
    Proposed,
    Dismissed,
    Promoted,
}

/// One note's state inside a refinement session.
#[view]
pub struct NoteRefinementItem {
    pub note_id: String,
    pub title: String,
    pub note_status: ProjectNoteStatus,
    pub state: NoteRefinementState,
    /// Why the note was dismissed from this refinement session.
    pub reason: String,
    /// Tickets this note already produced, if it was promoted earlier.
    pub produced_tickets: Vec<ProjectNoteTicketLink>,
    pub proposals: Vec<NoteRefinementProposal>,
}

/// One change the discussion made to a draft, with the reason it was made.
#[view]
pub struct RefinementDraftRevision {
    pub kind: RefinementRevisionKind,
    pub reason: String,
    /// Draft fields that changed (revised), or an empty list for lineage entries.
    pub fields: Vec<String>,
    /// The other drafts this one was split from/into or merged with.
    pub related_action_ids: Vec<String>,
    pub created_at: String,
}

#[contract]
pub enum RefinementRevisionKind {
    Revised,
    Split,
    Merged,
    Dropped,
}

/// A proposal pointer; the full action stays in the planning_actions ledger.
#[view]
pub struct NoteRefinementProposal {
    pub action_id: String,
    pub intent: RefineIntent,
    pub title: String,
    pub status: PlanningActionStatus,
    pub task_id: Option<String>,
    /// What the discussion changed in this draft and why, oldest first.
    pub revisions: Vec<RefinementDraftRevision>,
}

#[contract]
pub enum NoteRefinementSessionStatus {
    Open,
    Completed,
}

/// A refinement session as the conversation renders it after a reload.
#[view]
pub struct NoteRefinementSession {
    pub id: String,
    pub project_id: String,
    pub conversation_id: String,
    pub status: NoteRefinementSessionStatus,
    pub notes: Vec<NoteRefinementItem>,
    pub created_at: String,
    pub updated_at: String,
}

/// Harness file readers cut a single line at 2,000 characters.
pub const PLANNING_CONTEXT_MAX_LINE_LENGTH: usize = 2_000;

/// Break lines longer than `max` UTF-16 units near whitespace, never splitting a surrogate pair.
pub fn wrap_planning_context(text: &str, max: usize) -> String {
    let width = max.max(2);
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let units: Vec<u16> = line.encode_utf16().collect();
        if units.len() <= width {
            out.push(line.to_string());
            continue;
        }
        let mut rest: &[u16] = &units;
        while rest.len() > width {
            let space = rest[..width].iter().rposition(|unit| *unit == u16::from(b' '));
            let mut cut = match space {
                Some(index) if index as f64 > width as f64 / 2.0 => index + 1,
                _ => width,
            };
            let before = rest[cut - 1];
            let after = rest.get(cut).copied().unwrap_or(0);
            if (0xD800..=0xDBFF).contains(&before) && (0xDC00..=0xDFFF).contains(&after) {
                cut -= 1;
            }
            out.push(String::from_utf16_lossy(&rest[..cut]));
            rest = &rest[cut..];
        }
        out.push(String::from_utf16_lossy(rest));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn design_decisions_replace_the_tail_section() {
        let once = with_design_decision("Build it.", DesignDecision::Required, " because UI ");
        assert_eq!(once, "Build it.\n\n## Design decision\n\nRequired — because UI");
        let twice = with_design_decision(&once, DesignDecision::NotRequired, "copy only");
        assert_eq!(twice, "Build it.\n\n## Design decision\n\nNot required — copy only");
    }

    #[test]
    fn actions_with_a_decision_need_a_reason() {
        let err = crate::parse::<PlanningActionInput>(&json!({ "kind": "create_task", "title": "x", "designDecision": "required" }))
            .unwrap_err();
        assert_eq!(err.issues[0].message, "Explain why design is or is not required.");
        assert_eq!(err.issues[0].path, vec![PathSegment::from("designReason")]);
        let ok = crate::parse::<PlanningActionInput>(&json!({ "kind": "delegate", "taskId": "t", "objective": "go" })).unwrap();
        assert!(matches!(ok, PlanningActionInput::Delegate(DelegateAction { risk: Risk::Low, .. })));
    }

    #[test]
    fn long_lines_wrap_near_spaces() {
        let line = format!("{} {}", "a".repeat(8), "b".repeat(8));
        assert_eq!(wrap_planning_context(&line, 10), format!("{} \n{}", "a".repeat(8), "b".repeat(8)));
        assert_eq!(wrap_planning_context(&"c".repeat(5), 2), "cc\ncc\nc");
        assert_eq!(wrap_planning_context("😀😀", 3), "😀\n😀");
    }
}
