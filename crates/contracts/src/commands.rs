use serde_json::{Map, Value};

use crate::attachments::MAX_ATTACHMENTS;
use crate::configuration::{ConfigurationScope, MAX_CONFIGURATION_VALUE};
use crate::discovery::DiscoveryPackageInput;
use crate::delegations::PersonDecision;
use crate::design_review::{DesignContext, DesignDirectionDecision, DesignGate, DesignGateDecision, DesignIntent, DesignOutputMode, DesignStage};
use crate::domain::{
    ChatDecisionWidget, ChatDeliveryMode, InitialTaskStatus, ProjectIntegrationProvider, ProjectStage, ProjectTaskKind, ProjectTaskStatus, Risk,
    MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE,
};
use crate::environments::{
    EnvironmentKind, EnvironmentReleaseFlowInput, EnvironmentRequirement, ENVIRONMENT_KEY_MAX, ENVIRONMENT_NAME_MAX, ENVIRONMENT_REQUIREMENTS_MAX, ENVIRONMENT_URL_MAX,
    ENVIRONMENT_VERSION_MAX,
};
use crate::delegations::MAX_UPDATE_TEXT;
use crate::events::{ApprovalDecision, DiscoveryDecisionKind};
use crate::harness_credentials::{harness_credential_kind_schema, CredentialCiphertext, RecoveryWrap, VaultRecipient};
use crate::planning::{DesignDecision, DESIGN_DECISION_MAX_REASON};
use crate::project_vault::{LocalCheckoutInput, PROJECT_VAULT_MAX_FILE_BYTES, PROJECT_VAULT_MAX_PATH};
use crate::{contract, payloads, view};

/// A browser-supplied image: base64 (optionally a data URL), not yet stored.
#[contract]
pub struct ImageAttachmentInput {
    #[contract(min = 1, max = 200)]
    pub name: String,
    #[contract(min = 1, max = 100)]
    pub mime_type: String,
    #[contract(min = 1)]
    pub data: String,
}

/// A repository a project should own.
#[contract]
pub struct RepositoryInput {
    #[contract(trim)]
    pub name: Option<String>,
    #[contract(trim)]
    pub remote_url: Option<String>,
    #[contract(trim)]
    pub default_branch: Option<String>,
    /// A path on the control plane's own disk to seed the mirror from.
    #[contract(trim)]
    pub source_path: Option<String>,
    /// The checkout this repository was added from, on the computer that has it.
    pub local_checkout: Option<LocalCheckoutInput>,
}

/// The surfaces a command may address (the supervisor has its own route).
#[contract]
pub enum ChatRefSurface {
    Workstream,
    Planning,
    Breakout,
    Design,
    Canvas,
}

/// A chat reference in a command; mirrors `ChatRef` without the supervisor.
#[contract]
pub struct ChatRefInput {
    pub surface: ChatRefSurface,
    #[contract(id)]
    pub id: String,
}

/// The command surfaces plus the supervisor, which sends through its own route but picks its harness here.
#[contract]
pub enum ChatChoiceSurface {
    Workstream,
    Planning,
    Breakout,
    Design,
    Canvas,
    Supervisor,
}

/// The chat a harness choice is kept for.
#[contract]
pub struct ChatChoiceRefInput {
    pub surface: ChatChoiceSurface,
    #[contract(id)]
    pub id: String,
}

/// The gesture that caused a board write.
#[contract(derive(Default))]
pub enum BoardStartTrigger {
    Drag,
    Reorder,
    Keyboard,
    StatusEdit,
    #[default]
    Board,
}

#[contract]
pub struct TaskCreate {
    #[contract(id)]
    pub project_id: String,
    /// Repository inside the project; omitted uses the project's first.
    #[contract(id)]
    pub repo_id: Option<String>,
    #[contract(min(1, "Title is required"))]
    pub title: String,
    #[contract(default)]
    pub objective: String,
    #[contract(default = Risk::Low)]
    pub risk: Risk,
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    pub requires_approval: Option<bool>,
    #[contract(max = MAX_ATTACHMENTS, default)]
    pub attachments: Vec<ImageAttachmentInput>,
    /// Spawn this execution from a planning task.
    #[contract(id)]
    pub project_task_id: Option<String>,
    /// An investigation for a PM's question: no repository, branch, change request or planning task.
    #[contract(default)]
    pub investigation: bool,
    /// Limit the workstream's runs to this computer.
    #[contract(id)]
    pub runtime_id: Option<String>,
    /// What the computer must have, such as `macos` or `xcode>=16`. The run waits for one that does, and its
    /// follow-ups keep the needs. What the ticket and the playbook ask for is added, as is what Autopilot guesses.
    #[contract(max = 20)]
    pub needs: Option<Vec<String>>,
    /// Open a board ticket for this work and start it through the board's
    /// start, so the project's workflow decides it like any other ticket.
    /// Ignored when `projectTaskId` names one.
    #[contract(default)]
    pub ticket: bool,
}

#[contract]
pub struct RunRef {
    #[contract(id)]
    pub run_id: String,
}

#[contract]
pub struct RunMessage {
    #[contract(id)]
    pub run_id: String,
    #[contract(min = 1)]
    pub text: String,
}

#[contract]
pub struct WorkstreamForkTranscript {
    #[contract(id)]
    pub workstream_id: String,
    /// Close the source workstream once the new one exists.
    #[contract(default = true)]
    pub archive_source: bool,
    /// Continue on a different harness/model — often the point of starting over.
    pub adapter: Option<String>,
    pub model: Option<String>,
    /// The harness instance (imported config) to run on. Omitted keeps the last run's when the
    /// harness is unchanged; an empty string is the ambient config (or the project's assigned
    /// account).
    pub profile_id: Option<String>,
}

/// A message may be image-only: the text is optional when an image is attached.
#[contract]
pub struct WorkstreamMessage {
    #[contract(id)]
    pub workstream_id: String,
    #[contract(default)]
    pub text: String,
    #[contract(max = MAX_ATTACHMENTS, default)]
    pub attachments: Vec<ImageAttachmentInput>,
    /// Deliver now: interrupt the running turn.
    pub interrupt: Option<bool>,
    /// Which agent of the workstream's group gets it: the id of a workstream, a run or a node turn, as listed by
    /// `GET /api/workstreams/{id}/agents`. Left out, it is the workstream's own agent.
    #[contract(trim, min = 1, max = 200)]
    pub to: Option<String>,
}

/// Tell the project's PM how delegated work is going, without ending it.
#[contract]
pub struct WorkstreamReport {
    #[contract(id)]
    pub workstream_id: String,
    #[contract(trim, min(1, "Write the update"), max = MAX_UPDATE_TEXT)]
    pub text: String,
    /// A repeat with the same key is the same update.
    #[contract(trim, min = 1, max = 200)]
    pub request_key: Option<String>,
}

#[contract]
pub struct ApprovalResolve {
    #[contract(id)]
    pub approval_id: String,
    pub decision: ApprovalDecision,
    pub note: Option<String>,
    /// Also allow matching tool calls in this project from now on.
    pub remember: Option<bool>,
    /// Approve this call and switch the project to auto-approve.
    pub auto_approve: Option<bool>,
    /// An investigation approval's reach: the computer it was asked for, or every computer the project uses.
    pub reach: Option<ApprovalReach>,
    /// The number of the option chosen, for a discovery choice or an agent's question; left out with a `note`, the answer is the user's own.
    #[contract(min = 1, max = crate::discovery::DISCOVERY_OPTIONS_MAX)]
    pub option: Option<i64>,
}

/// Where an investigation approval applies.
#[contract]
pub enum ApprovalReach {
    Computer,
    Project,
}

#[contract]
pub struct WorkstreamRef {
    #[contract(id)]
    pub workstream_id: String,
}

fn person_review(value: &Value) -> Vec<crate::schema::Issue> {
    let has = |key: &str| value.get(key).and_then(Value::as_str).is_some_and(|text| !text.is_empty());
    let missing = |key: &str, message: &str| vec![crate::schema::Issue::custom(vec![crate::schema::PathSegment::from(key)], message)];
    match value.get("decision").and_then(Value::as_str) {
        Some("approve") if !has("head") => missing("head", "Name the commit that was read"),
        Some("request_changes") if !has("comments") => missing("comments", "Say what should change"),
        _ => Vec::new(),
    }
}

/// A person's review of a change that waits on them.
#[contract(refine = person_review)]
pub struct WorkstreamReview {
    #[contract(id)]
    pub workstream_id: String,
    pub decision: PersonDecision,
    /// The commit the person read, which is the item's `head`. An approval needs it and is refused when the change has moved on.
    #[contract(trim, max = 64)]
    pub head: Option<String>,
    /// What the engineer goes on with. A request for changes needs it.
    #[contract(trim, max = 20000)]
    pub comments: Option<String>,
}

#[contract]
pub struct WorkstreamOpenChange {
    #[contract(id)]
    pub workstream_id: String,
    pub provider: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub draft: Option<bool>,
}

#[contract]
pub struct HarnessProfileImport {
    #[contract(id)]
    pub harness_id: String,
    #[contract(min = 1)]
    pub path: String,
    pub name: Option<String>,
    pub settings: Option<Map<String, Value>>,
}

#[contract]
pub struct ProfileRef {
    #[contract(id)]
    pub profile_id: String,
}

/// What a reviewer runs from the playbook in a workstream's checkout.
#[contract]
pub enum VerifyAction {
    Test,
    Run,
    Fake,
    Real,
    Capture,
}

#[contract]
pub struct WorkstreamVerify {
    #[contract(id)]
    pub workstream_id: String,
    pub action: VerifyAction,
    #[contract(trim, max = 200)]
    pub route: Option<String>,
}

#[contract]
pub struct HarnessModelsRefresh {
    #[contract(id)]
    pub harness_id: Option<String>,
    #[contract(id)]
    pub runtime_id: Option<String>,
}

#[contract]
pub struct HarnessInstall {
    #[contract(id)]
    pub harness_id: String,
    #[contract(id)]
    pub runtime_id: String,
}

#[contract]
pub struct HarnessProfileCreate {
    #[contract(id)]
    pub harness_id: String,
    #[contract(min = 1)]
    pub name: String,
    pub settings: Option<Map<String, Value>>,
}

#[contract]
pub struct HarnessProfileUpdate {
    #[contract(id)]
    pub profile_id: String,
    pub settings: Map<String, Value>,
}

/// Create or replace the install's credential vault: envelopes only.
#[contract]
pub struct HarnessVaultSave {
    pub recovery_wrap: RecoveryWrap,
    #[contract(max = 200, default)]
    pub recipients: Vec<VaultRecipient>,
}

#[contract]
pub struct HarnessVaultRewrap {
    #[contract(max = 200)]
    pub recipients: Vec<VaultRecipient>,
}

/// Attach an encrypted credential to a profile; there is no plaintext field.
#[contract]
pub struct HarnessCredentialSave {
    #[contract(id)]
    pub profile_id: String,
    #[contract(schema = harness_credential_kind_schema())]
    pub kind: String,
    pub ciphertext: CredentialCiphertext,
}

#[contract]
pub struct RotatedCiphertext {
    #[contract(id)]
    pub id: String,
    pub ciphertext: CredentialCiphertext,
}

/// Rotate the vault key in one atomic write.
#[contract]
pub struct HarnessVaultRotate {
    pub recovery_wrap: RecoveryWrap,
    #[contract(max = 200)]
    pub recipients: Vec<VaultRecipient>,
    #[contract(max = 500)]
    pub credentials: Vec<RotatedCiphertext>,
    /// Required when a live broker account exists.
    #[contract(max = 100)]
    pub broker_accounts: Option<Vec<RotatedCiphertext>>,
    /// Required when a project vault file exists.
    #[contract(max = 5000)]
    pub project_files: Option<Vec<RotatedCiphertext>>,
    /// Required when an environment access credential is stored.
    #[contract(max = 200)]
    pub access_grants: Option<Vec<RotatedCiphertext>>,
}

/// Store one local configuration file in the project vault; ciphertext only.
#[contract]
pub struct ProjectVaultFileSave {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub repo_id: String,
    #[contract(min = 1, max = PROJECT_VAULT_MAX_PATH)]
    pub path: String,
    pub ciphertext: CredentialCiphertext,
    #[contract(min = 1, max = PROJECT_VAULT_MAX_FILE_BYTES)]
    pub size: i64,
    #[contract(min = 64, max = 64)]
    pub sha256: String,
    #[contract(min = 0, max = 0o777)]
    pub mode: i64,
    #[contract(trim, max = 80)]
    pub source_machine_id: Option<String>,
}

#[contract]
pub struct ProjectVaultFileRemove {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub file_id: String,
}

/// Record where a repository is checked out on one computer.
#[contract]
pub struct ProjectRepositoryLinkCheckout {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub repo_id: String,
    pub local_checkout: LocalCheckoutInput,
}

/// Create an empty private repository on a forge for a checkout without a remote.
#[contract]
pub struct ForgeRepositoryCreate {
    #[contract(trim, min = 1, max = 80)]
    pub forge: String,
    #[contract(trim, max = 200)]
    pub owner: Option<String>,
    #[contract(trim, min = 1, max = 200)]
    pub name: String,
    /// The approved client device the push credential is sealed to.
    #[contract(trim, max = 200)]
    pub device_id: Option<String>,
}

/// Register this native app as a trusted client device (idempotent by key).
#[contract]
pub struct DeviceRegister {
    #[contract(trim, max = 120, default)]
    pub name: String,
    #[contract(trim, max = 200)]
    pub host: Option<String>,
    #[contract(trim, max = 80)]
    pub os: Option<String>,
    #[contract(trim, max = 80)]
    pub arch: Option<String>,
    /// `machineIdFromRaw` of this machine, so Settings groups the app with its worker.
    #[contract(trim, max = 80)]
    pub machine_id: Option<String>,
    #[contract(min = 1)]
    pub public_key: String,
}

#[contract]
pub struct ProjectCreate {
    #[contract(min = 1)]
    pub name: String,
    #[contract(default)]
    pub description: String,
    /// Lifecycle stage in the portfolio. Existing callers keep an active project.
    #[contract(default = ProjectStage::Active)]
    pub stage: ProjectStage,
    /// Project-level settings; free-form so new capabilities can be added.
    #[contract(default)]
    pub configuration: Map<String, Value>,
    /// The first repository, supplied either as a nested object or with the legacy flat fields the
    /// old "one repository == one project" form used.
    pub repository: Option<RepositoryInput>,
    #[contract(default)]
    pub repositories: Vec<RepositoryInput>,
    #[contract(trim)]
    pub remote_url: Option<String>,
    #[contract(trim)]
    pub default_branch: Option<String>,
    #[contract(trim)]
    pub source_path: Option<String>,
}

#[contract]
pub struct ProjectUpdate {
    #[contract(id)]
    pub project_id: String,
    #[contract(min = 1)]
    pub name: Option<String>,
    pub description: Option<String>,
    pub stage: Option<ProjectStage>,
    pub configuration: Option<Map<String, Value>>,
}

#[contract]
pub struct ProjectAddRepository {
    #[contract(id)]
    pub project_id: String,
    pub repository: Option<RepositoryInput>,
    #[contract(trim)]
    pub name: Option<String>,
    #[contract(trim)]
    pub remote_url: Option<String>,
    #[contract(trim)]
    pub default_branch: Option<String>,
    #[contract(trim)]
    pub source_path: Option<String>,
}

#[contract]
pub struct ProjectRepositoryRef {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub repo_id: String,
}

#[contract]
pub struct ProjectReorder {
    /// The complete tab order.
    #[contract(min = 1, items(id))]
    pub project_ids: Vec<String>,
}

#[contract]
pub struct ProjectTaskCreate {
    #[contract(id)]
    pub project_id: String,
    #[contract(min(1, "Title is required"))]
    pub title: String,
    #[contract(default)]
    pub objective: String,
    #[contract(default = ProjectTaskStatus::Backlog)]
    pub status: ProjectTaskStatus,
    /// Ordinary feature tickets are the norm. A design ticket is normally created by the Needs
    /// design flag; accepting the kind here keeps imports and tests able to create one explicitly.
    #[contract(default = ProjectTaskKind::Feature)]
    pub kind: ProjectTaskKind,
    /// The project application the ticket's work belongs to.
    #[contract(trim, min = 1, max = 64)]
    pub application_id: Option<String>,
    /// Default-off; setting it creates/links exactly one design ticket.
    #[contract(default)]
    pub needs_design: bool,
    pub design_intent: Option<DesignIntent>,
    pub design_mode: Option<DesignOutputMode>,
    #[contract(trim, min = 1)]
    pub design_pack_id: Option<String>,
    /// Breadth of the first directions iteration; four when omitted.
    #[contract(min = 1, max = 8)]
    pub design_count: Option<i64>,
    /// Facts used to pre-fill an iteration brief.
    pub design_context: Option<DesignContext>,
    /// What the computer its runs get must have, such as `macos` or `xcode>=16`.
    #[contract(max = 20)]
    pub needs: Option<Vec<String>>,
    /// Optional external tracker identity, for Linear/GitHub Issues sync.
    pub external_source: Option<String>,
    pub external_id: Option<String>,
    pub external_identifier: Option<String>,
    pub external_number: Option<i64>,
    pub external_url: Option<String>,
    /// Preliminary assignment, pushed to the tracker on the next sync.
    pub assignee_id: Option<String>,
    pub assignee_name: Option<String>,
    pub assignee_email: Option<String>,
}

#[contract]
pub struct ProjectTaskUpdate {
    #[contract(id)]
    pub task_id: String,
    #[contract(id)]
    pub project_id: Option<String>,
    #[contract(min = 1)]
    pub title: Option<String>,
    pub objective: Option<String>,
    pub status: Option<ProjectTaskStatus>,
    /// The gesture that caused this write; recorded on a start, never trusted for eligibility.
    #[contract(default)]
    pub trigger: BoardStartTrigger,
    /// The project application the ticket's work belongs to; null clears it.
    #[contract(trim, min = 1, max = 64)]
    pub application_id: Option<Option<String>>,
    /// Toggling this on a feature ticket creates or links one design ticket; toggling it off before
    /// any stage work removes that ticket without an orphan. Once design work has started the flag
    /// cannot silently delete it.
    pub needs_design: Option<bool>,
    pub design_intent: Option<DesignIntent>,
    pub design_mode: Option<DesignOutputMode>,
    #[contract(trim, min = 1)]
    pub design_pack_id: Option<Option<String>>,
    pub design_context: Option<DesignContext>,
    /// What the computer its next run gets must have. The user's list is the whole answer, also when it is empty; an
    /// agent's is added to what Autopilot works out. Null goes back to what Autopilot works out alone.
    #[contract(max = 20)]
    pub needs: Option<Option<Vec<String>>>,
    pub external_source: Option<String>,
    pub external_id: Option<String>,
    pub external_identifier: Option<String>,
    pub external_number: Option<i64>,
    pub external_url: Option<String>,
    /// Null clears the assignment; omitted leaves it untouched.
    pub assignee_id: Option<Option<String>>,
    pub assignee_name: Option<Option<String>>,
    pub assignee_email: Option<Option<String>>,
}

/// Set or clear the worker harness/account/model this ticket starts on; it never starts or changes work.
#[contract]
pub struct ProjectTaskWorker {
    #[contract(id)]
    pub task_id: String,
    /// Null returns the ticket to the project worker default.
    #[contract(trim, min = 1, max = 80, nullish)]
    pub adapter: Option<String>,
    #[contract(trim, min = 1, max = 160, nullish)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 120, nullish)]
    pub profile_id: Option<String>,
}

#[contract]
pub struct ProjectTaskAssign {
    #[contract(id)]
    pub task_id: String,
    pub assignee_id: Option<Option<String>>,
    pub assignee_name: Option<Option<String>>,
    pub assignee_email: Option<Option<String>>,
}

/// Hide an imported ticket from the board's default view (display state only).
#[contract]
pub struct ProjectTaskIgnore {
    #[contract(id)]
    pub task_id: String,
    /// True hides the ticket by default; false restores it.
    #[contract(default = true)]
    pub ignored: bool,
}

/// Move/reorder a task: `task_ids` is the complete destination column order.
#[contract]
pub struct ProjectTaskReorder {
    #[contract(id)]
    pub task_id: String,
    pub status: ProjectTaskStatus,
    #[contract(min = 1, items(id))]
    pub task_ids: Vec<String>,
    /// The gesture that caused the move. Only a board command can reach the start path; sync writes
    /// the row directly and planning automation uses a `planning:` actor, so neither can start a
    /// worker.
    #[contract(default)]
    pub trigger: BoardStartTrigger,
}

#[contract]
pub struct TaskRef {
    #[contract(id)]
    pub task_id: String,
}

/// A human skips one ticket's design gate, with a reason.
#[contract]
pub struct ProjectTaskSkipDesign {
    #[contract(id)]
    pub task_id: String,
    #[contract(trim, min(1, "Say why the design pass is being skipped"), max = 2000)]
    pub reason: String,
}

/// Resolve an open discovery: split the ticket or accept the risk; the engineering agent never sends it.
#[contract]
pub struct ProjectTaskDecideDiscovery {
    #[contract(id)]
    pub task_id: String,
    pub decision: DiscoveryDecisionKind,
    /// For a split: the packages to create, as suggested or adjusted.
    #[contract(max = 8, default)]
    pub packages: Vec<DiscoveryPackageInput>,
}

/// Choose a discovery approach by number, or the user's own in `text`; when no run waits, the ticket starts with it.
#[contract]
pub struct ProjectTaskChooseDiscoveryOption {
    #[contract(id)]
    pub task_id: String,
    /// The chosen approach (1-based). Left out with `text`, the user chose their own approach.
    #[contract(min = 1, max = crate::discovery::DISCOVERY_OPTIONS_MAX)]
    pub option: Option<i64>,
    /// The user's own approach, or a note beside the chosen option.
    #[contract(trim, max = crate::discovery::DISCOVERY_OPTION_TEXT_MAX)]
    pub text: Option<String>,
}

#[contract]
pub struct ProjectNoteCreate {
    #[contract(id)]
    pub project_id: String,
    #[contract(max = MAX_PROJECT_NOTE_TITLE, default)]
    pub title: String,
    #[contract(max = MAX_PROJECT_NOTE_BODY, default)]
    pub body: String,
}

/// A person edits an initiative with the same rules as the PM's tool; only a person signs off.
#[contract]
pub struct InitiativeEdit {
    #[contract(id)]
    pub project_id: String,
    pub change: crate::initiatives::InitiativeOperation,
}

#[contract]
pub struct ProjectNoteUpdate {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub note_id: String,
    #[contract(max = MAX_PROJECT_NOTE_TITLE)]
    pub title: Option<String>,
    #[contract(max = MAX_PROJECT_NOTE_BODY)]
    pub body: Option<String>,
    /// Optimistic-concurrency guard; a stale value is a conflict, not a save.
    #[contract(positive)]
    pub expected_revision: Option<i64>,
}

/// A note lifecycle step (shape, archive, restore).
#[contract]
pub struct ProjectNoteStep {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub note_id: String,
    #[contract(positive)]
    pub expected_revision: Option<i64>,
}

#[contract]
pub struct ProjectNotePromote {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub note_id: String,
    #[contract(positive)]
    pub expected_revision: Option<i64>,
    #[contract(trim, min(1, "A ticket title is required"), max = MAX_PROJECT_NOTE_TITLE)]
    pub title: String,
    /// Omitted copies the note body.
    #[contract(max = MAX_PROJECT_NOTE_BODY)]
    pub objective: Option<String>,
    #[contract(default = InitialTaskStatus::Backlog)]
    pub status: InitialTaskStatus,
}

/// Create one ticket from an approved refinement proposal.
#[contract]
pub struct ProjectNoteRefineCreate {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub note_id: String,
    #[contract(id)]
    pub proposal_id: String,
    #[contract(trim, min(1, "A ticket title is required"), max = MAX_PROJECT_NOTE_TITLE)]
    pub title: String,
    #[contract(trim, min(1, "An outcome is required"), max = MAX_PROJECT_NOTE_BODY)]
    pub outcome: String,
    #[contract(trim, min(1, "Boundaries are required"), max = MAX_PROJECT_NOTE_BODY)]
    pub boundaries: String,
    #[contract(trim, min(1, "Acceptance criteria are required"), max = MAX_PROJECT_NOTE_BODY)]
    pub acceptance_criteria: String,
    #[contract(default = InitialTaskStatus::Backlog)]
    pub status: InitialTaskStatus,
    /// `required` creates the feature and its one linked design ticket.
    pub design_decision: DesignDecision,
    #[contract(trim, min = 1, max = DESIGN_DECISION_MAX_REASON)]
    pub design_reason: String,
}

/// Apply an update proposal to the ticket already linked to the note.
#[contract]
pub struct ProjectNoteRefineUpdate {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub note_id: String,
    #[contract(id)]
    pub task_id: String,
    #[contract(trim, min(1, "A ticket title is required"), max = MAX_PROJECT_NOTE_TITLE)]
    pub title: String,
    #[contract(trim, min(1, "An outcome is required"), max = MAX_PROJECT_NOTE_BODY)]
    pub outcome: String,
    #[contract(trim, min(1, "Boundaries are required"), max = MAX_PROJECT_NOTE_BODY)]
    pub boundaries: String,
    #[contract(trim, min(1, "Acceptance criteria are required"), max = MAX_PROJECT_NOTE_BODY)]
    pub acceptance_criteria: String,
    pub design_decision: DesignDecision,
    #[contract(trim, min = 1, max = DESIGN_DECISION_MAX_REASON)]
    pub design_reason: String,
}

#[contract]
pub struct ProjectIntegrationSave {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub integration_id: Option<String>,
    #[contract(schema = crate::domain::project_integration_provider_schema(), default = "linear")]
    pub provider: ProjectIntegrationProvider,
    #[contract(trim)]
    pub name: Option<String>,
    #[contract(default = true)]
    pub enabled: bool,
    #[contract(default)]
    pub config: Map<String, Value>,
}

#[contract]
pub struct ProjectIntegrationRef {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub integration_id: String,
}

/// Save the model-routing switch and/or the Jev key (null or empty revokes it).
#[contract]
pub struct ProjectRoutingSave {
    #[contract(id)]
    pub project_id: String,
    pub auto_route_models: Option<bool>,
    #[contract(max = 512)]
    pub jev_api_key: Option<Option<String>>,
}

/// Add (no `application_id`), rename or remove one of the project's applications.
#[contract]
pub struct ProjectApplicationSave {
    #[contract(id)]
    pub project_id: String,
    #[contract(trim, min = 1, max = 64)]
    pub application_id: Option<String>,
    #[contract(trim, min = 1, max = crate::applications::APPLICATION_NAME_MAX)]
    pub name: Option<String>,
    /// The project repository the application lives in; null unlinks it.
    #[contract(trim, min = 1, max = 64)]
    pub repo_id: Option<Option<String>>,
    pub remove: Option<bool>,
}

/// Store a protected reply's value; it is never returned or echoed.
#[contract]
pub struct ConfigValueSave {
    #[contract(id)]
    pub request_id: String,
    #[contract(min = 1, max = MAX_CONFIGURATION_VALUE)]
    pub value: String,
    pub scope: ConfigurationScope,
}

#[contract]
pub struct ConfigValueRevoke {
    #[contract(id)]
    pub request_id: String,
}

#[contract]
pub struct ProjectIntegrationSync {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub integration_id: Option<String>,
}

#[contract]
pub struct ProjectImportConductor {
    /// Specific Conductor repository ids. Omitted imports every available project.
    #[contract(items(id))]
    pub external_ids: Option<Vec<String>>,
    #[contract(default)]
    pub include_hidden: bool,
}

#[contract]
pub struct ProjectSyncConductor {
    #[contract(items(id))]
    pub project_ids: Option<Vec<String>>,
}

/// Design review v1 entry point (kept for compatibility).
#[contract]
pub struct DesignReviewStart {
    #[contract(id)]
    pub project_id: String,
    /// The feature ticket the design serves.
    #[contract(id)]
    pub project_task_id: Option<String>,
    #[contract(trim, min(1, "A review title is required"), max = 300)]
    pub title: String,
    #[contract(trim, min(1, "A design brief is required"), max = 60000)]
    pub brief: String,
    pub mode: DesignOutputMode,
    #[contract(default = DesignIntent::NewFeature)]
    pub intent: DesignIntent,
    /// Omitted means the built-in stage prompts.
    #[contract(trim, min = 1)]
    pub pack_id: Option<String>,
    /// Breadth of the first directions iteration; four when omitted.
    #[contract(min = 1, max = 8)]
    pub design_count: Option<i64>,
}

#[contract]
pub struct DesignStageRun {
    #[contract(id)]
    pub review_id: String,
    pub stage: DesignStage,
    #[contract(trim, min = 1)]
    pub harness: Option<String>,
    /// Model for this stage; the harness default is used when omitted.
    #[contract(trim, max = 200)]
    pub model: Option<String>,
    /// An imported account of `harness`; the project's assigned account when omitted.
    #[contract(trim, min = 1, max = 200)]
    pub profile_id: Option<String>,
    #[contract(max = 20000, default)]
    pub notes: String,
    #[contract(min = 1, max = 8)]
    pub count: Option<i64>,
}

#[contract]
pub struct DesignCountSet {
    #[contract(id)]
    pub review_id: String,
    #[contract(min = 1, max = 8)]
    pub count: i64,
}

#[contract]
pub struct DesignDirectionDecide {
    #[contract(id)]
    pub review_id: String,
    #[contract(trim, min = 1)]
    pub direction_id: String,
    pub decision: DesignDirectionDecision,
    /// Defaults to the latest directions version.
    #[contract(id)]
    pub version_id: Option<String>,
    #[contract(max = 2000, default)]
    pub note: String,
}

#[contract]
pub struct DesignPrototypeRun {
    #[contract(id)]
    pub review_id: String,
    #[contract(trim, min = 1)]
    pub direction_id: String,
    #[contract(trim, min = 1)]
    pub harness: Option<String>,
    #[contract(trim, max = 200)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 200)]
    pub profile_id: Option<String>,
    #[contract(max = 20000, default)]
    pub notes: String,
}

/// Decide one of the three human gates.
#[contract]
pub struct DesignGateDecide {
    #[contract(id)]
    pub review_id: String,
    pub gate: DesignGate,
    pub decision: DesignGateDecision,
    #[contract(id)]
    pub version_id: String,
    /// Required for G2; must be an id declared by the directions version.
    #[contract(trim, min = 1)]
    pub direction_id: Option<String>,
    #[contract(max = 4000, default)]
    pub note: String,
    /// The harness the stage this decision continues into runs on; routing decides when omitted.
    #[contract(trim, min = 1)]
    pub harness: Option<String>,
    #[contract(trim, max = 200)]
    pub model: Option<String>,
    /// An imported account of `harness`; the project's assigned account when omitted.
    #[contract(trim, min = 1, max = 200)]
    pub profile_id: Option<String>,
}

#[contract]
pub struct DesignTicketStart {
    #[contract(id)]
    pub task_id: String,
    #[contract(trim, min = 1)]
    pub harness: Option<String>,
    #[contract(max = 20000, default)]
    pub notes: String,
}

fn message_or_image(value: &Value) -> Vec<crate::schema::Issue> {
    let text = value.get("text").and_then(Value::as_str).unwrap_or_default();
    let images = value.get("attachments").and_then(Value::as_array).map_or(0, Vec::len);
    if crate::js::length(text) > 0 || images > 0 {
        Vec::new()
    } else {
        vec![crate::schema::Issue::custom(vec![crate::schema::PathSegment::from("text")], "Write a message first")]
    }
}

/// Reply to the design agent: text, images, or both.
#[contract(refine = message_or_image)]
pub struct DesignMessageSend {
    #[contract(id)]
    pub review_id: String,
    #[contract(trim, max = 20000, default)]
    pub text: String,
    /// Images attached to this reply, sent to the model with it.
    #[contract(max = MAX_ATTACHMENTS, default)]
    pub attachments: Vec<ImageAttachmentInput>,
    #[contract(trim, min = 1)]
    pub harness: Option<String>,
    #[contract(trim, max = 200)]
    pub model: Option<String>,
    /// An imported account of `harness`; the project's assigned account when omitted.
    #[contract(trim, min = 1, max = 200)]
    pub profile_id: Option<String>,
}

#[contract]
pub struct DesignDesignPick {
    #[contract(id)]
    pub review_id: String,
    #[contract(trim, min = 1)]
    pub option_id: String,
    #[contract(max = 4000, default)]
    pub note: String,
    #[contract(trim, min = 1)]
    pub harness: Option<String>,
    #[contract(trim, max = 200)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 200)]
    pub profile_id: Option<String>,
}

#[contract]
pub struct AppSettingsUpdate {
    pub auto_update: Option<bool>,
    #[contract(max = 32, items(trim, min = 1, max = 80))]
    pub harness_fallback_order: Option<Vec<String>>,
    /// Replaces the global harness defaults; validated by `parse_harness_defaults`.
    pub harness_defaults: Option<Map<String, Value>>,
    /// Replaces what each workstream type may read and write; validated by `parse_workstream_permissions`. An empty object restores the unrestricted default.
    pub workstream_permissions: Option<Map<String, Value>>,
    /// The install-wide Jev key: write-only; null or empty revokes it.
    #[contract(max = 512)]
    pub jev_api_key: Option<Option<String>>,
}

#[contract]
pub struct Empty {}

fn manifest_or_source(value: &Value) -> Vec<crate::schema::Issue> {
    let present = |key: &str| crate::js::truthy(value.get(key));
    if present("manifest") == present("source") {
        vec![crate::schema::Issue::custom(Vec::new(), "Give a manifest or a source, not both")]
    } else {
        Vec::new()
    }
}

/// Add a plugin to the workspace, or replace the installed version of it.
#[contract(refine = manifest_or_source)]
pub struct PluginInstall {
    /// The manifest itself, for a plugin with no server code to fetch.
    pub manifest: Option<Box<crate::workspace::PluginManifest>>,
    /// Where to fetch the plugin from; its manifest is read from the source.
    pub source: Option<Box<crate::workspace::PluginSource>>,
    /// Permissions the person installing it approved by name.
    #[contract(max = 16, items(trim, min = 1, max = 80))]
    pub approve: Option<Vec<String>>,
}

#[contract]
pub struct PluginRef {
    #[contract(trim, min = 1)]
    pub plugin_id: String,
}

#[contract]
pub struct LayoutSave {
    pub layout: Box<crate::workspace::Layout>,
    /// The revision the edit was made against; a stale one is refused.
    #[contract(nonnegative)]
    pub revision: Option<i64>,
}

#[contract]
pub struct ProjectNoteTransfer {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub note_id: String,
    #[contract(id)]
    pub target_project_id: String,
    #[contract(positive)]
    pub expected_revision: Option<i64>,
}

/// Capture a note from anywhere, with no project required.
#[contract]
pub struct NoteCapture {
    #[contract(max = MAX_PROJECT_NOTE_TITLE, default)]
    pub title: String,
    #[contract(trim, min(1, "Write a note first"), max = MAX_PROJECT_NOTE_BODY)]
    pub body: String,
}

#[contract]
pub struct NoteCaptureResolve {
    #[contract(id)]
    pub capture_id: String,
    #[contract(id)]
    pub project_id: String,
}

#[contract]
pub struct CaptureRef {
    #[contract(id)]
    pub capture_id: String,
}

/// Send a message to any chat; `request_key` makes a retry idempotent.
#[contract]
pub struct ChatSend {
    pub r#ref: ChatRefInput,
    #[contract(max = 100000, default)]
    pub text: String,
    #[contract(max = MAX_ATTACHMENTS)]
    pub attachments: Option<Vec<ImageAttachmentInput>>,
    pub interrupt: Option<bool>,
    #[contract(trim, min = 1, max = 80)]
    pub adapter: Option<String>,
    #[contract(trim, max = 200)]
    pub model: Option<String>,
    /// An imported account of `adapter`; the project's assigned account when omitted.
    #[contract(trim, min = 1, max = 200)]
    pub profile_id: Option<String>,
    #[contract(trim, min = 1, max = 200)]
    pub request_key: String,
    /// For a chat whose engine keeps pending messages (PM, breakout): `queue` (the default) waits
    /// for the running turn, `steer` stops it and is delivered next. `interrupt: true` means
    /// `steer`.
    pub mode: Option<ChatDeliveryMode>,
}

#[contract]
pub struct ChatStop {
    pub r#ref: ChatRefInput,
}

/// Choose the harness, account and model for a chat; applied to every turn sent without one.
#[contract]
pub struct ChatHarnessSelect {
    pub r#ref: ChatChoiceRefInput,
    /// Null or omitted returns the chat to its default routing.
    #[contract(trim, min = 1, max = 80, nullish)]
    pub adapter: Option<String>,
    #[contract(trim, max = 200, nullish)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 200, nullish)]
    pub profile_id: Option<String>,
}

/// Declare or edit one environment on a project.
#[contract]
pub struct EnvironmentDeclare {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub environment_id: Option<String>,
    #[contract(trim, min = 1, max = ENVIRONMENT_NAME_MAX)]
    pub name: String,
    #[contract(default = EnvironmentKind::Custom)]
    pub kind: EnvironmentKind,
    #[contract(trim, max = ENVIRONMENT_URL_MAX)]
    pub url: Option<String>,
    /// The integration that reports state; `none` means nothing is connected.
    #[contract(trim, min = 1, max = ENVIRONMENT_KEY_MAX, default = "none")]
    pub provider: String,
    pub protected: Option<bool>,
    /// The application (repository) this environment belongs to.
    #[contract(id, nullish)]
    pub repository_id: Option<String>,
    /// How its deployed version and state are read; null clears it.
    #[contract(nullish)]
    pub release_flow: Option<EnvironmentReleaseFlowInput>,
    #[contract(max = ENVIRONMENT_REQUIREMENTS_MAX, default)]
    pub required_checks: Vec<EnvironmentRequirement>,
    #[contract(max = ENVIRONMENT_REQUIREMENTS_MAX, default)]
    pub required_flags: Vec<EnvironmentRequirement>,
}

/// Look again for environments and their release flow; declared ones are kept.
#[contract]
pub struct EnvironmentDetect {
    #[contract(id)]
    pub project_id: String,
}

/// Release the reviewed production candidate; the user confirms both names.
#[contract]
pub struct EnvironmentRelease {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub environment_id: String,
    #[contract(trim, min = 1, max = ENVIRONMENT_VERSION_MAX)]
    pub version: String,
    #[contract(trim, max = 120)]
    pub commit: Option<String>,
    #[contract(literal = true)]
    pub confirm: bool,
    #[contract(max = ENVIRONMENT_NAME_MAX)]
    pub confirm_environment: String,
    #[contract(max = ENVIRONMENT_VERSION_MAX)]
    pub confirm_version: String,
}

/// Start the release agent, which checks and releases per the project's runbook; refused without a runbook.
#[contract]
pub struct ReleaseStart {
    #[contract(id)]
    pub project_id: String,
    /// The environment to release to; omitted is the project's production environment.
    #[contract(id)]
    pub environment_id: Option<String>,
}

#[contract]
pub struct ChatPendingUpdate {
    pub r#ref: ChatRefInput,
    #[contract(id)]
    pub id: String,
    #[contract(trim, min = 1, max = 30000)]
    pub text: Option<String>,
    pub mode: Option<ChatDeliveryMode>,
}

#[contract]
pub struct ChatPendingRemove {
    pub r#ref: ChatRefInput,
    #[contract(id)]
    pub id: String,
}

#[contract]
pub struct ChatPendingDeliver {
    pub r#ref: ChatRefInput,
    #[contract(id)]
    pub id: Option<String>,
}

/// Decide a widget in a chat.
#[contract]
pub struct ChatDecide {
    pub r#ref: ChatRefInput,
    pub widget: ChatDecisionWidget,
    #[contract(id)]
    pub target_id: String,
    #[contract(trim, min = 1, max = 40)]
    pub decision: String,
    #[contract(max = 500, items(min = 1))]
    pub ids: Option<Vec<String>>,
    #[contract(max = 4000)]
    pub note: Option<String>,
}

payloads! {
    CommandInput, schema: command_payload_schema, parse: parse_command, unknown: "Unknown command: {}",
    {
        "task.create" => TaskCreate(TaskCreate),
        "task.retry" => TaskRetry(RunRef),
        "run.cancel" => RunCancel(RunRef),
        "run.message" => RunMessage(RunMessage),
        "workstream.forkTranscript" => WorkstreamForkTranscript(WorkstreamForkTranscript),
        "workstream.message" => WorkstreamMessage(WorkstreamMessage),
        "workstream.report" => WorkstreamReport(WorkstreamReport),
        "approval.resolve" => ApprovalResolve(ApprovalResolve),
        "workstream.integrate" => WorkstreamIntegrate(WorkstreamRef),
        /// Approve a change that review leaves to a person, or send it back to its engineer with
        /// comments. Both are also posted as a review on the forge. An approval does not merge:
        /// that is `workstream.integrate`.
        "workstream.review" => WorkstreamReview(WorkstreamReview),
        /// Run one of the project's playbook operations in a workstream's checkout, so a reviewer
        /// can run the tests, start the app (`fake` or `real` data) or take a screenshot before
        /// approving. `route` names the screen for `capture`.
        "workstream.verify" => WorkstreamVerify(WorkstreamVerify),
        /// Mark a draft pull/merge request ready for review.
        "workstream.markReady" => WorkstreamMarkReady(WorkstreamRef),
        /// Start a follow-up run that brings the latest base in and resolves conflicts.
        "workstream.fixConflicts" => WorkstreamFixConflicts(WorkstreamRef),
        "workstream.archive" => WorkstreamArchive(WorkstreamRef),
        "workstream.unarchive" => WorkstreamUnarchive(WorkstreamRef),
        /// Give up the commits one computer holds unpushed, so the next run may start elsewhere
        /// from what the remote has.
        "workstream.unpushed.discard" => WorkstreamUnpushedDiscard(WorkstreamRef),
        /// Push commits the forge refused once more, after the cause was fixed (e.g. the
        /// credential's scope).
        "workstream.unpushed.retry" => WorkstreamUnpushedRetry(WorkstreamRef),
        "workstream.openChange" => WorkstreamOpenChange(WorkstreamOpenChange),
        "harness.profile.import" => HarnessProfileImport(HarnessProfileImport),
        "harness.profile.delete" => HarnessProfileDelete(ProfileRef),
        /// Ask the runtime that owns a harness to re-read its live model list.
        ///
        /// Normal reads come from the freshly validated catalog the runtime reports; this command
        /// is the manual refresh for when a provider changed its set.
        "harness.models.refresh" => HarnessModelsRefresh(HarnessModelsRefresh),
        /// Install a harness CLI on one computer's worker (Settings → Computers).
        "harness.install" => HarnessInstall(HarnessInstall),
        "harness.profile.create" => HarnessProfileCreate(HarnessProfileCreate),
        "harness.profile.update" => HarnessProfileUpdate(HarnessProfileUpdate),
        /// Create or replace the install's credential vault.
        ///
        /// The native app creates the vault key, recovery key and every wrapped copy; the control
        /// plane stores only the recovery ciphertext and the sealed envelopes. Re-sending the same
        /// vault is idempotent for a reconnect.
        "harness.vault.save" => HarnessVaultSave(HarnessVaultSave),
        /// Add wrapped copies after a fresh-device recovery or a newly approved runtime.
        "harness.vault.rewrap" => HarnessVaultRewrap(HarnessVaultRewrap),
        /// Attach an encrypted credential to a harness profile.
        ///
        /// There is deliberately no plaintext field: the only accepted value is the AEAD envelope
        /// the native app produced.
        "harness.credential.save" => HarnessCredentialSave(HarnessCredentialSave),
        /// Rotate the vault key in one atomic write.
        ///
        /// The native app decrypts every credential under the old key, generates a new vault key,
        /// re-encrypts every credential, seals the new key to every remaining approved device and
        /// re-wraps it for recovery. Only envelopes travel here; neither key nor plaintext ever
        /// reaches the control plane.
        "harness.vault.rotate" => HarnessVaultRotate(HarnessVaultRotate),
        /// Store one local configuration file in the project vault, or replace the one at that
        /// path. Ciphertext only: the native app encrypted it under the vault key with
        /// `projectVaultAad`.
        "project.vault.file.save" => ProjectVaultFileSave(ProjectVaultFileSave),
        "project.vault.file.remove" => ProjectVaultFileRemove(ProjectVaultFileRemove),
        /// Record where a repository is checked out on one computer.
        "project.repository.linkCheckout" => ProjectRepositoryLinkCheckout(ProjectRepositoryLinkCheckout),
        /// Create an empty private repository on a forge for a checkout that has no remote. The
        /// answer carries the forge's git credential sealed to the calling device, so the app can
        /// push the checkout from the computer that has it.
        "forge.repository.create" => ForgeRepositoryCreate(ForgeRepositoryCreate),
        /// Register this native app as a trusted client device (idempotent by key).
        "device.register" => DeviceRegister(DeviceRegister),
        "project.create" => ProjectCreate(ProjectCreate),
        "project.update" => ProjectUpdate(ProjectUpdate),
        /// Attach another repository to an existing project.
        "project.addRepository" => ProjectAddRepository(ProjectAddRepository),
        /// Attach a repository that already exists in another project.
        ///
        /// Importing a multi-repository product can leave one project per checkout. Assigning the
        /// repository row (rather than cloning it again) lets the user group those checkouts after
        /// the fact; the workstreams follow the repository.
        "project.assignRepository" => ProjectAssignRepository(ProjectRepositoryRef),
        /// Detach a repository. A repository with workstreams is kept: deleting it would silently
        /// orphan branches and history.
        "project.removeRepository" => ProjectRemoveRepository(ProjectRepositoryRef),
        "project.reorder" => ProjectReorder(ProjectReorder),
        /// Planning tasks live above workstreams. Creating one only records intent; it never starts
        /// an agent. A worker is spawned with `task.create` (which carries the optional
        /// `projectTaskId`).
        "projectTask.create" => ProjectTaskCreate(ProjectTaskCreate),
        "projectTask.update" => ProjectTaskUpdate(ProjectTaskUpdate),
        /// Set or clear the worker harness/account/model this ticket starts on.
        ///
        /// This records a choice; it never starts, approves, retries or merges work. A null adapter
        /// returns the ticket to the project worker default.
        "projectTask.worker" => ProjectTaskWorker(ProjectTaskWorker),
        /// Assign or unassign a planning task.
        ///
        /// The assignee is provider-neutral in the contract. For a Linear-backed task the id is the
        /// Linear user id, so a local assignment can be pushed back to the ticket without a
        /// display-name lookup.
        "projectTask.assign" => ProjectTaskAssign(ProjectTaskAssign),
        /// Hide an imported ticket from the board's default view.
        ///
        /// This is display state, never a workflow state: it does not change status, cancel or
        /// delete the ticket, or touch the external issue. Local tickets have no external origin to
        /// ignore, so the server rejects them.
        "projectTask.ignore" => ProjectTaskIgnore(ProjectTaskIgnore),
        /// Move/reorder a task on the board.
        ///
        /// `taskIds` is the complete destination column order, exactly like `project.reorder`. A
        /// drag sends the order it rendered, so the server can persist one coherent column instead
        /// of interpreting pixel offsets.
        "projectTask.reorder" => ProjectTaskReorder(ProjectTaskReorder),
        "projectTask.delete" => ProjectTaskDelete(TaskRef),
        /// A human skips the design gate of one ticket, with a reason. Only the current gate is
        /// skipped; the design ticket stays, and the skip is stored as a skip, never as an
        /// approval.
        "projectTask.skipDesign" => ProjectTaskSkipDesign(ProjectTaskSkipDesign),
        /// Re-enable the design pass of a skipped ticket: the block returns.
        "projectTask.reenableDesign" => ProjectTaskReenableDesign(TaskRef),
        /// Resolve an open discovery: split the ticket (as suggested or adjusted) or accept the
        /// risk and continue. The PM or the ticket's decision form sends it; the engineering agent
        /// never does.
        "projectTask.decideDiscovery" => ProjectTaskDecideDiscovery(ProjectTaskDecideDiscovery),
        /// Choose among the approaches discovery offered on a ticket, from the ticket page: one by
        /// number, or the user's own in `text`. A run waiting on the choice receives it, as from
        /// the workstream's card; when nothing waits (the separate Discovery step), the ticket
        /// starts with it.
        "projectTask.chooseDiscoveryOption" => ProjectTaskChooseDiscoveryOption(ProjectTaskChooseDiscoveryOption),
        /// Rough notes are project-scoped scratch material above the planning board.
        ///
        /// Every note command carries the project id so a note can never be read or mutated through
        /// another project's route. There is deliberately no command that moves a note between
        /// projects.
        "projectNote.create" => ProjectNoteCreate(ProjectNoteCreate),
        "projectNote.update" => ProjectNoteUpdate(ProjectNoteUpdate),
        /// A person edits an initiative: rename it, change an owner, add or remove an item,
        /// complete or reopen with linked evidence, or sign it off. The same rules as the PM's
        /// `initiative` tool decide it; only a person signs off.
        "initiative.edit" => InitiativeEdit(InitiativeEdit),
        "projectNote.shape" => ProjectNoteShape(ProjectNoteStep),
        "projectNote.archive" => ProjectNoteArchive(ProjectNoteStep),
        "projectNote.restore" => ProjectNoteRestore(ProjectNoteStep),
        "projectNote.promote" => ProjectNotePromote(ProjectNotePromote),
        /// Create one planning ticket from an approved refinement proposal.
        ///
        /// `proposalId` is the planning action that was approved. It is recorded on the note→ticket
        /// link so the same proposal can never create two tickets, even if two windows race the
        /// approval.
        "projectNote.refineCreate" => ProjectNoteRefineCreate(ProjectNoteRefineCreate),
        /// Apply an update proposal to the ticket already linked to the note.
        "projectNote.refineUpdate" => ProjectNoteRefineUpdate(ProjectNoteRefineUpdate),
        /// Create or update a project-scoped integration.
        ///
        /// `config` is deliberately open-ended: each provider driver validates the fields it needs,
        /// so adding a tracker never requires a schema migration or a new command. Credentials in
        /// `config` are masked by the read model.
        "project.integration.save" => ProjectIntegrationSave(ProjectIntegrationSave),
        "project.integration.delete" => ProjectIntegrationDelete(ProjectIntegrationRef),
        /// Save this project's model-routing switch and/or its Jev credential.
        ///
        /// The Jev key is written to the project credential store and never returned. `null` (or an
        /// empty string) revokes it.
        ///
        /// Add, rename or remove one of the project's applications. With no `applicationId`, `name`
        /// adds a new one. Removing needs `remove: true`.
        "project.application.save" => ProjectApplicationSave(ProjectApplicationSave),
        "project.routing.save" => ProjectRoutingSave(ProjectRoutingSave),
        /// Store the value the user entered in a protected reply for one request.
        ///
        /// The value is written to the existing credential store and never returned, logged or
        /// echoed into the conversation. The card only learns presence.
        "config.value.save" => ConfigValueSave(ConfigValueSave),
        /// Delete a stored value so dependent work reports it as missing again.
        "config.value.revoke" => ConfigValueRevoke(ConfigValueRevoke),
        "project.mcp.save" => ProjectMcpSave(crate::project_mcps::ProjectMcpSave),
        "project.mcp.remove" => ProjectMcpRemove(crate::project_mcps::ProjectMcpRemove),
        "project.mcp.credential" => ProjectMcpCredential(crate::project_mcps::ProjectMcpCredentialRequest),
        "project.mcp.oauth.start" => ProjectMcpOAuthStart(crate::project_mcps::ProjectMcpOAuthStart),
        "project.mcp.oauth.disconnect" => ProjectMcpOAuthDisconnect(crate::project_mcps::ProjectMcpOAuthDisconnect),
        /// Run one integration, or every enabled integration on the project.
        "project.integration.sync" => ProjectIntegrationSync(ProjectIntegrationSync),
        "project.importConductor" => ProjectImportConductor(ProjectImportConductor),
        "project.syncConductor" => ProjectSyncConductor(ProjectSyncConductor),
        /// Design review v1 entry point (kept for compatibility).
        ///
        /// Design is now feature-scoped: starting from a feature ticket resolves to that ticket's
        /// one design ticket/review. Starting without a ticket is rejected because project-level
        /// reviews are migrated to design tickets.
        "design.review.start" => DesignReviewStart(DesignReviewStart),
        /// Run (or re-run) one fixed-artifact stage.
        ///
        /// `harness` is a per-run override and must be one of the qualified harnesses for the
        /// review's mode and pack. The result records the chosen harness and the reason, so the
        /// decision is auditable.
        ///
        /// `count` sets the directions breadth for this run (and for later runs until changed). It
        /// is ignored by other stages.
        "design.stage.run" => DesignStageRun(DesignStageRun),
        /// Change how many directions the next directions iteration should produce.
        ///
        /// This edits only unstarted work: it never rewrites an earlier set, and it refuses while a
        /// stage is running or after the review is handed off.
        "design.count.set" => DesignCountSet(DesignCountSet),
        /// Keep or discard one direction in the latest directions iteration.
        ///
        /// This is a carry-forward decision, not a gate. It is refused once G2 has chosen a
        /// direction so reviewed sessions cannot be rewritten.
        "design.direction.decide" => DesignDirectionDecide(DesignDirectionDecide),
        /// Turn a kept direction into a clickable prototype for review.
        ///
        /// Records G2 for the direction if it is still pending, then runs the Spec stage in HTML
        /// prototype mode. It does not approve G3 or hand off: the human still reviews the
        /// prototype and pins it through the normal gate.
        "design.prototype.run" => DesignPrototypeRun(DesignPrototypeRun),
        /// Decide one of the exactly three human gates. Rejection leaves the stage open so a new
        /// version can be run; only approval advances the review.
        "design.gate.decide" => DesignGateDecide(DesignGateDecide),
        /// Start (or continue) the design loop owned by a design ticket.
        ///
        /// This is an explicit human action, like starting a worker. It runs the next runnable
        /// stage, moves the design ticket to in_progress/in_review and never creates a workstream
        /// or a run. When a gate is pending the command refuses until the gate is decided.
        "design.ticket.start" => DesignTicketStart(DesignTicketStart),
        /// Reply to the design agent from the studio.
        ///
        /// The reply becomes the notes for the next runnable stage, so an answer during discovery
        /// refines the brief/critique, and an answer while the four designs are pending produces a
        /// new, informed set of options.
        "design.message.send" => DesignMessageSend(DesignMessageSend),
        /// Finalize the design step by choosing one of the visual options.
        ///
        /// This records G2 for the option, compiles the spec from it and pins the spec into handoff
        /// in one human action. The implementation ticket is the only thing created; no worker
        /// starts.
        "design.design.pick" => DesignDesignPick(DesignDesignPick),
        "app.settings.update" => AppSettingsUpdate(AppSettingsUpdate),
        "app.update" => AppUpdate(Empty),
        /// Add a plugin to the workspace, or replace the installed version of it.
        "plugin.install" => PluginInstall(PluginInstall),
        "plugin.enable" => PluginEnable(PluginRef),
        "plugin.disable" => PluginDisable(PluginRef),
        "plugin.uninstall" => PluginUninstall(PluginRef),
        "layout.save" => LayoutSave(LayoutSave),
        "layout.reset" => LayoutReset(Empty),
        /// Move a filed note to another project.
        ///
        /// The note keeps its body, author and capture time. The source project stops listing it
        /// and the move is recorded so both project histories stay honest. Promotion links a ticket
        /// to one project, so promoted notes cannot move.
        "projectNote.transfer" => ProjectNoteTransfer(ProjectNoteTransfer),
        /// Capture a note from anywhere, with no project required.
        ///
        /// The command returns the accepted `pending` record immediately; routing happens in the
        /// background. An inline `#project` token is optional and is interpreted by the server,
        /// never by a picker.
        "note.capture" => NoteCapture(NoteCapture),
        /// Answer an ambiguous/unknown route by choosing the destination yourself.
        "note.capture.resolve" => NoteCaptureResolve(NoteCaptureResolve),
        /// Re-run the router for a capture whose processing failed.
        "note.capture.retry" => NoteCaptureRetry(CaptureRef),
        /// Mark a filed/failed notification as seen.
        "note.capture.ack" => NoteCaptureAck(CaptureRef),
        /// Send a message to any chat. `requestKey` makes a retry return the first result instead
        /// of sending twice. `interrupt` stops a running workstream turn and delivers now; a chat
        /// that cannot queue refuses while busy.
        "chat.send" => ChatSend(ChatSend),
        /// Stop the chat's queued or running turn.
        "chat.stop" => ChatStop(ChatStop),
        /// Choose the harness, account and model for a chat that has a harness picker. It is kept
        /// for that chat until changed and applies to every turn sent without one. No `adapter`
        /// returns the chat to its default routing.
        "chat.harness.select" => ChatHarnessSelect(ChatHarnessSelect),
        /// Change a message that is still pending: its text, or whether it queues or steers.
        /// Refused once delivery has started.
        ///
        /// Declare or edit one environment on a project.
        ///
        /// `environmentId` updates an existing row; omitting it appends a new one. A production
        /// environment is protected by default, so it can never be silently converted into an
        /// unprotected preview.
        "environment.declare" => EnvironmentDeclare(EnvironmentDeclare),
        /// Look at the project's repositories again for production, staging and preview
        /// environments and the release flow that deploys them. Manually declared environments are
        /// never overwritten.
        "environment.detect" => EnvironmentDetect(EnvironmentDetect),
        /// Release the reviewed production candidate to one environment.
        ///
        /// `confirm` must be literally true and the two confirmation strings must name the
        /// environment and version the user saw. The server re-reads the candidate and its
        /// blockers; a changed candidate is refused rather than releasing something the user did
        /// not confirm.
        "environment.release" => EnvironmentRelease(EnvironmentRelease),
        /// Start the release agent: it runs the pre-release checks and, when nothing blocks, rolls
        /// out a release the way the project's release runbook says. The press is the user's
        /// decision to release now; the agent decides nothing about timing. Refused when the
        /// project has no release runbook.
        "release.start" => ReleaseStart(ReleaseStart),
        "chat.pending.update" => ChatPendingUpdate(ChatPendingUpdate),
        /// Remove a message that is still pending. Refused once delivery has started.
        "chat.pending.remove" => ChatPendingRemove(ChatPendingRemove),
        /// Deliver held pending messages now (after a failed or stopped turn). With `id`, a message
        /// whose delivery failed is retried first.
        "chat.pending.deliver" => ChatPendingDeliver(ChatPendingDeliver),
        /// Decide a widget in a chat: an approval, a PM action or refinement, a design gate or a
        /// design option. `targetId` is the approval, action, refinement session, design version or
        /// option id.
        "chat.decide" => ChatDecide(ChatDecide),
    }
}

/// What a command answered (`POST /api/commands`).
#[view]
pub struct CommandResult {
    pub ok: bool,
    #[contract(optional)]
    pub result: Option<Map<String, Value>>,
    #[contract(optional)]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn commands_apply_defaults_and_report_the_first_issue() {
        let command = parse_command("task.create", Some(&json!({ "projectId": "p", "title": "Ship" }))).unwrap();
        let CommandInput::TaskCreate(task) = command else { panic!("task.create") };
        assert_eq!(task.risk, Risk::Low);
        assert!(task.attachments.is_empty());
        let err = parse_command("task.create", Some(&json!({ "projectId": "p", "title": "" }))).unwrap_err();
        assert_eq!(err.message(), "Title is required");
        assert_eq!(parse_command("nope", None).unwrap_err().message(), "Unknown command: nope");
    }

    #[test]
    fn null_and_missing_assignees_stay_apart() {
        let CommandInput::ProjectTaskAssign(cleared) =
            parse_command("projectTask.assign", Some(&json!({ "taskId": "t", "assigneeId": null }))).unwrap()
        else {
            panic!()
        };
        assert_eq!(cleared.assignee_id, Some(None));
        assert_eq!(cleared.assignee_name, None);
    }

    #[test]
    fn the_head_of_product_keeps_a_harness_choice_but_sends_and_stops_only_through_its_own_routes() {
        let chat = json!({ "surface": "supervisor", "id": crate::supervisor::SUPERVISOR_ID });
        assert!(parse_command("chat.harness.select", Some(&json!({ "ref": chat, "adapter": "codex", "model": "gpt-5" }))).is_ok());
        assert!(parse_command("chat.harness.select", Some(&json!({ "ref": chat, "adapter": null }))).is_ok());
        assert!(parse_command("chat.send", Some(&json!({ "ref": chat, "text": "Hi", "requestKey": "k" }))).is_err());
        assert!(parse_command("chat.stop", Some(&json!({ "ref": chat }))).is_err());
    }

    #[test]
    fn a_repository_input_carries_the_checkout_it_came_from_and_one_without_still_parses() {
        let parsed: RepositoryInput = crate::parse(&json!({ "remoteUrl": "git@github.com:acme/app.git", "localCheckout": { "path": " /Users/me/app ", "machineId": "m-1" } })).unwrap();
        assert_eq!(serde_json::to_value(parsed.local_checkout).unwrap(), json!({ "path": "/Users/me/app", "machineId": "m-1" }));
        assert!(crate::parse::<RepositoryInput>(&json!({ "remoteUrl": "/Users/me/app" })).unwrap().local_checkout.is_none());
        assert!(crate::parse::<RepositoryInput>(&json!({ "localCheckout": { "path": "/x" } })).is_err());
    }

    #[test]
    fn the_vault_save_command_carries_ciphertext_and_metadata_only_and_an_old_rotation_parses() {
        let vector: Value = serde_json::from_str(include_str!("../data/project-vault.vectors.json")).unwrap();
        let credentials: Value = serde_json::from_str(include_str!("../data/harness-credentials.vectors.json")).unwrap();
        let save = json!({ "projectId": "proj_1", "repoId": "repo_1", "path": ".env", "ciphertext": vector["ciphertext"], "size": 27, "sha256": "a".repeat(64), "mode": 0o600 });
        let with = |field: &str, value: Value| {
            let mut payload = save.clone();
            payload[field] = value;
            parse_command("project.vault.file.save", Some(&payload))
        };
        assert!(parse_command("project.vault.file.save", Some(&save)).is_ok());
        assert!(with("size", json!(256 * 1024 + 1)).is_err());
        assert!(with("mode", json!(0o1000)).is_err());
        let mut full = save.clone();
        full["sourceMachineId"] = json!("m-1");
        let CommandInput::ProjectVaultFileSave(parsed) = parse_command("project.vault.file.save", Some(&full)).unwrap() else { panic!("project.vault.file.save") };
        let mut fields: Vec<String> = serde_json::to_value(parsed).unwrap().as_object().unwrap().keys().cloned().collect();
        fields.sort();
        assert_eq!(fields, ["ciphertext", "mode", "path", "projectId", "repoId", "sha256", "size", "sourceMachineId"], "ciphertext and metadata only");
        let rotate = json!({ "recoveryWrap": credentials["recovery"]["wrap"], "recipients": [], "credentials": [] });
        assert!(parse_command("harness.vault.rotate", Some(&rotate)).is_ok());
        let mut with_files = rotate.clone();
        with_files["projectFiles"] = json!([{ "id": "pvf_1", "ciphertext": vector["ciphertext"] }]);
        assert!(parse_command("harness.vault.rotate", Some(&with_files)).is_ok());
    }
}
