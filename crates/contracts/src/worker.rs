use serde_json::{Map, Value};

use crate::attachments::AttachmentData;
use crate::chat::ChatSurface;
use crate::credential_broker::{LeaseBilling, LeaseBrokerCapability};
use crate::design_review::DesignHandoffReference;
use crate::harness::{
    DetectedHarness, HarnessConfigCandidate, HarnessInstance, HarnessModelCatalog, HarnessUsage,
};
use crate::harness_credentials::{HarnessCredentialProbe, LeaseCredential, SealedBoxEnvelope};
use crate::project_vault::LeaseProjectFile;
use crate::runtime_identity::RuntimeApprovalState;
use crate::views::ReportedRunUsage;
use crate::worker_protocol::{LeaseChat, LeaseGit, LeaseGitForge, LeasePurpose, WorkspaceDiffStat, WorkspaceTransport};
use crate::{contract, view};

/// A run-scoped capability the worker hands to the harness; the token authorises exactly one lease.
#[view]
pub struct AgentToolAccess {
    /// Project-scoped PM tools; never available to code runs.
    #[contract(optional)]
    pub planning_url: Option<String>,
    /// Null when the repository has no review remote.
    pub open_change_url: Option<String>,
    pub image_url: String,
    #[contract(optional)]
    pub memory_url: Option<String>,
    /// Where the harness asks before a tool call; present only when the project opted into guardrails, and without it the harness runs with full access.
    #[contract(optional)]
    pub approval_url: Option<String>,
    /// Where `ap` calls the platform's MCP tools in a turn that has no `image_url`.
    #[contract(optional)]
    pub mcp_url: Option<String>,
    /// Bearer token scoped to the current run.
    pub token: String,
}

#[view]
pub struct WorkerCapabilities {
    pub adapters: Vec<String>,
    pub models: Vec<String>,
    pub cwd_worktrees: bool,
    #[contract(optional)]
    pub max_concurrent: Option<i64>,
    #[contract(optional)]
    pub harnesses: Option<Vec<DetectedHarness>>,
    #[contract(optional)]
    pub config_candidates: Option<Vec<HarnessConfigCandidate>>,
    #[contract(optional)]
    pub instances: Option<Vec<HarnessInstance>>,
    /// Worker protocol version; absent means 1.
    #[contract(optional)]
    pub protocol: Option<i64>,
    /// Supports the read-only portfolio role.
    #[contract(optional)]
    pub supervisor_chat: Option<bool>,
    /// Runs the voice role with tool grants on the supervisor surface.
    #[contract(optional)]
    pub voice_chat: Option<bool>,
    /// Transports this runtime can run leases with; absent means `["shared"]`.
    #[contract(optional)]
    pub workspaces: Option<Vec<WorkspaceTransport>>,
    /// Runs forge workspace leases; older workers must not receive one.
    #[contract(optional)]
    pub forge_workspace: Option<bool>,
    /// Prepares a workstream's checkout on demand for `workspace.exec`; an older worker must not be sent one.
    #[contract(optional)]
    pub checkout_on_demand: Option<bool>,
    /// Runs `investigate.exec` and `investigate.stop`; an older worker must not be sent one.
    #[contract(optional)]
    pub investigate: Option<bool>,
    /// Opens an `investigate.exec` request's grant credentials into the command's environment; an older worker must not be sent one.
    #[contract(optional)]
    pub investigate_live: Option<bool>,
    /// Writes an approved credential into a run's checkout (`credential.file.write`); an older worker must not be sent one.
    #[contract(optional)]
    pub credential_files: Option<bool>,
    /// Hands a run over to another computer and takes one over (`run.handoff`, a lease's `handoff`); an older worker must not be sent one.
    #[contract(optional)]
    pub env_switch: Option<bool>,
    /// Serves links to runs on other computers (`device.link`) and reaches phones on other computers (`phones.holds` with `far`); an older worker must not be sent one.
    #[contract(optional)]
    pub reach: Option<bool>,
    /// Makes devices on this computer (`devices.made`) and opens vault items for them; an older worker must not be sent one.
    #[contract(optional)]
    pub makes_devices: Option<bool>,
    /// What it can make them with: `docker`, `apple-container`, `tart`, `firecracker`; absent with `makesDevices` means only `docker`.
    #[contract(optional)]
    pub device_drivers: Option<Vec<String>>,
    /// It runs a project's services for the devices it makes.
    #[contract(optional)]
    pub device_services: Option<bool>,
    /// Runs `desktop.exec`: it can start a virtual desktop for a run; an older worker must not be sent one.
    #[contract(optional)]
    pub desktop: Option<bool>,
    /// The kinds of virtual desktop this computer can start now; absent with `desktop` means only `macos`.
    #[contract(optional)]
    pub desktop_kinds: Option<Vec<String>>,
    /// Docker on this computer: whether it is installed, runs and publishes a loopback port a run can reach. Project services need it.
    #[contract(optional)]
    pub docker: Option<crate::project_services::DockerCheck>,
    /// The commit the worker was built from, when its supervisor knows it.
    #[contract(optional)]
    pub commit: Option<String>,
    /// Why its supervisor cannot update it to the latest main (local changes, another branch, a failed build).
    #[contract(optional)]
    pub update_note: Option<String>,
}

#[view]
pub struct WorkerHello {
    pub runtime_id: String,
    pub token: String,
    pub name: String,
    pub host: String,
    pub os: String,
    pub arch: String,
    #[contract(optional)]
    pub machine_id: Option<String>,
    /// Canonical `x25519:` public key.
    #[contract(optional)]
    pub public_key: Option<String>,
    #[contract(optional)]
    pub fingerprint: Option<String>,
    /// A new id for every worker process, so a restarted process is not mistaken for the one that still owns its runs.
    #[contract(optional)]
    pub incarnation: Option<String>,
    /// Run ids this process is actually executing, for a control plane that does not read `active_leases`.
    #[contract(optional)]
    pub active_runs: Option<Vec<String>>,
    /// Lease ids this process is actually executing; exact where `active_runs` is not, since an old turn can run beside a newer lease.
    #[contract(optional)]
    pub active_leases: Option<Vec<String>>,
    /// What the probe manifest found on this computer; absent for a worker that does not probe.
    #[contract(optional)]
    pub facts: Option<Vec<crate::devices::DeviceFact>>,
    /// The ticket a made device enrols with, once, together with the token it chose for itself.
    #[contract(optional)]
    pub ticket: Option<String>,
    /// What this host can make devices with, and why not where it cannot.
    #[contract(optional)]
    pub drivers: Option<Vec<crate::devices::HostDriver>>,
    pub capabilities: WorkerCapabilities,
}

#[crate::contract]
pub enum LeaseCompletionStatus {
    Completed,
    Failed,
    Cancelled,
}

#[view]
pub struct LeaseHeartbeat {
    /// v2 names the surface; v1 implies it by the message type.
    #[contract(optional)]
    pub surface: Option<ChatSurface>,
    pub run_id: String,
    pub lease_id: String,
    pub epoch: i64,
}

#[view]
pub struct LeaseEventBody {
    #[contract(rename = "type")]
    pub kind: String,
    pub payload: Value,
}

#[view]
pub struct LeaseEvent {
    #[contract(optional)]
    pub surface: Option<ChatSurface>,
    pub run_id: String,
    pub lease_id: String,
    pub epoch: i64,
    pub event: LeaseEventBody,
}

#[view]
pub struct LeaseComplete {
    #[contract(optional)]
    pub surface: Option<ChatSurface>,
    pub run_id: String,
    pub lease_id: String,
    pub epoch: i64,
    pub status: LeaseCompletionStatus,
    #[contract(optional)]
    pub summary: Option<String>,
    #[contract(optional)]
    pub error: Option<String>,
    /// v2: the parsed contents of the lease's declared `chat.output` file.
    #[contract(optional)]
    pub output: Option<Value>,
    /// v1 design leases: the same contents under their old name.
    #[contract(optional)]
    pub artifact: Option<Value>,
    /// Git transport: the newest base branch commit the checkout held when the turn started.
    #[contract(optional)]
    pub base_sha: Option<String>,
    /// Git transport: the commit pushed; for a forge workspace, the branch head on the forge.
    #[contract(optional)]
    pub head_sha: Option<String>,
    /// Forge workspace: the branch against its base.
    #[contract(optional)]
    pub diff_stat: Option<WorkspaceDiffStat>,
    #[contract(optional)]
    pub changed_paths: Option<Vec<String>>,
    /// Forge workspace, conflict-fix run: whether the base merges cleanly; null when git could not tell.
    #[contract(optional)]
    pub merges_cleanly: Option<Option<bool>>,
    /// Git transport: the worktree's head when it holds commits that did not reach the remote.
    #[contract(optional)]
    pub unpushed_head: Option<String>,
    #[contract(optional)]
    pub usage: Option<ReportedRunUsage>,
}

#[view]
pub struct CredentialReadiness {
    pub profile_id: String,
    pub ready: bool,
    /// Safe, plaintext-free reason when `ready` is false.
    #[contract(optional)]
    pub detail: Option<Option<String>>,
}

#[view]
pub struct CredentialsReport {
    pub profiles: Vec<CredentialReadiness>,
}

/// One configured account's allowance as a runtime read it.
#[view]
pub struct ProfileUsageReport {
    pub profile_id: String,
    pub usage: HarnessUsage,
}

/// The allowance of each configured account, read with its own credential.
#[view]
pub struct CredentialsUsage {
    pub profiles: Vec<ProfileUsageReport>,
}

/// Ask the broker for an access token to read one subscription account's allowance.
#[view]
pub struct BrokerTokenRequest {
    pub request_id: String,
    pub profile_id: String,
}

/// The answer to `broker.token`: a short-lived access token, or why there is none.
#[view]
pub struct BrokerTokenResult {
    pub request_id: String,
    pub ok: bool,
    #[contract(optional)]
    pub access_token: Option<String>,
    #[contract(optional)]
    pub account_id: Option<Option<String>>,
    #[contract(optional)]
    pub plan_type: Option<Option<String>>,
    #[contract(optional)]
    pub error: Option<String>,
}

/// A broker-held account a runtime may read the allowance of.
#[view]
pub struct BrokerUsageProfile {
    pub profile_id: String,
    pub harness_id: String,
}

#[view]
pub struct WorkspaceProbe {
    pub install_id: Option<String>,
}

#[view]
pub struct HarnessInstallResult {
    pub request_id: String,
    pub ok: bool,
    pub detail: String,
}

#[view]
pub struct ModelsRefreshResult {
    pub request_id: String,
    /// Fresh catalogs keyed by harness id.
    pub catalogs: indexmap::IndexMap<String, HarnessModelCatalog>,
    pub ok: bool,
    #[contract(optional)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type")]
pub enum WorkerToControl {
    #[serde(rename = "hello")]
    Hello(Box<WorkerHello>),
    #[serde(rename = "heartbeat")]
    Heartbeat(LeaseHeartbeat),
    #[serde(rename = "event")]
    Event(LeaseEvent),
    #[serde(rename = "complete")]
    Complete(LeaseComplete),
    #[serde(rename = "planning.heartbeat")]
    PlanningHeartbeat(LeaseHeartbeat),
    #[serde(rename = "planning.event")]
    PlanningEvent(LeaseEvent),
    #[serde(rename = "planning.complete")]
    PlanningComplete(LeaseComplete),
    #[serde(rename = "design.heartbeat")]
    DesignHeartbeat(LeaseHeartbeat),
    #[serde(rename = "design.event")]
    DesignEvent(LeaseEvent),
    #[serde(rename = "design.complete")]
    DesignComplete(LeaseComplete),
    #[serde(rename = "supervisor.heartbeat")]
    SupervisorHeartbeat(LeaseHeartbeat),
    #[serde(rename = "supervisor.event")]
    SupervisorEvent(LeaseEvent),
    #[serde(rename = "supervisor.complete")]
    SupervisorComplete(LeaseComplete),
    #[serde(rename = "credentials.report")]
    CredentialsReport(CredentialsReport),
    #[serde(rename = "credentials.usage")]
    CredentialsUsage(CredentialsUsage),
    #[serde(rename = "broker.token")]
    BrokerToken(BrokerTokenRequest),
    #[serde(rename = "workspace.probe")]
    WorkspaceProbe(WorkspaceProbe),
    #[serde(rename = "harness.install.result")]
    HarnessInstallResult(HarnessInstallResult),
    #[serde(rename = "models.refresh.result")]
    ModelsRefreshResult(ModelsRefreshResult),
    #[serde(rename = "workspace.exec.result")]
    WorkspaceExecResult(WorkspaceExecResult),
    #[serde(rename = "workspace.exec.progress")]
    WorkspaceExecProgress(WorkspaceExecProgress),
    #[serde(rename = "services.report")]
    ServicesReport(crate::project_services::ProjectServicesView),
    #[serde(rename = "phones.report")]
    PhonesReport(crate::phones::PhonesReport),
    #[serde(rename = "devices.report")]
    DevicesReport(crate::made_devices::DevicesReport),
}

/// The encrypted material an approved runtime receives on connect and when the vault changes.
#[view]
#[derive(Default)]
pub struct VaultDelivery {
    #[contract(optional)]
    pub vault_key: Option<Option<SealedBoxEnvelope>>,
    #[contract(optional)]
    pub credentials: Option<Vec<HarnessCredentialProbe>>,
    /// Configured accounts whose subscription the broker holds; their allowance is read with a minted token.
    #[contract(optional)]
    pub broker_profiles: Option<Vec<BrokerUsageProfile>>,
}

#[view]
pub struct HelloApproval {
    pub state: RuntimeApprovalState,
    pub fingerprint: Option<String>,
    pub key_changed: bool,
}

#[view]
pub struct HelloOk {
    pub runtime_id: String,
    pub heartbeat_ms: i64,
    /// Worker protocol version this control plane speaks; absent means 1.
    #[contract(optional)]
    pub protocol: Option<i64>,
    /// File the runtime reads and echoes back to prove a shared data directory.
    #[contract(optional)]
    pub workspace_probe: Option<String>,
    #[contract(optional)]
    pub approval: Option<HelloApproval>,
    #[contract(flatten)]
    pub vault: VaultDelivery,
    #[contract(optional)]
    pub toolbelt: Option<Toolbelt>,
}

/// Where the `ap` command reaches the platform outside a run; the token dies at this worker process's next hello.
#[view]
pub struct Toolbelt {
    pub url: String,
    pub token: String,
}

#[view]
pub struct VaultUpdate {
    #[contract(flatten)]
    pub vault: VaultDelivery,
}

#[view]
pub struct ModelsRefreshRequest {
    pub request_id: String,
    #[contract(optional)]
    pub harness_id: Option<String>,
}

#[view]
pub struct HarnessInstallRequest {
    pub request_id: String,
    pub harness_id: String,
}

#[view]
pub struct LeaseTask {
    pub title: String,
    pub objective: String,
    pub risk: String,
    /// What is new for the agent this turn, inline even when the objective goes to a context file so a resumed session sees it.
    #[contract(optional)]
    pub message: Option<String>,
    /// Images travel with the work, so a worker does not need to call back.
    #[contract(optional)]
    pub attachments: Option<Vec<AttachmentData>>,
    #[contract(optional)]
    pub design: Option<DesignHandoffReference>,
}

/// The harness configuration a run applies, when the task chose one.
#[view]
pub struct LeaseProfile {
    /// Env var the harness reads its config dir from.
    pub config_dir_env: Option<String>,
    pub subdir: Option<String>,
    pub files: indexmap::IndexMap<String, String>,
    pub settings: Map<String, Value>,
    /// The config directory the profile was imported from.
    #[contract(optional)]
    pub source_path: Option<Option<String>>,
}

#[view]
pub struct LeaseWorkspace {
    /// The control plane's path; a `git` transport worker uses its own directory.
    pub path: String,
    #[contract(optional)]
    pub transport: Option<WorkspaceTransport>,
    /// The forge remote and its sealed credential, for a shared checkout.
    #[contract(optional)]
    pub forge: Option<LeaseGitForge>,
    /// The run branch this worktree is on.
    pub branch: String,
    /// The workstream branch this run branch was forked from.
    pub base_ref: String,
    /// The branch the workstream will merge into.
    pub base_branch: String,
    pub repo_path: String,
}

pub fn repository_folder(name: &str) -> String {
    let mapped: String = name.chars().map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') { ch } else { '-' }).collect();
    let trimmed = mapped.trim_start_matches('.');
    let folder: String = if trimmed.is_empty() { "repository".into() } else { trimmed.chars().take(120).collect() };
    folder
}

/// A repository checked out beside the run's work for reading.
#[view]
pub struct LeaseRepository {
    /// The folder it is checked out in; a single path segment.
    pub name: String,
    /// The branch to check out, the repository's default.
    pub branch: String,
    pub forge: LeaseGitForge,
}

/// One leased chat turn.
#[view]
pub struct Lease {
    /// Protocol v1 surface marker, still sent beside `chat`.
    #[contract(optional)]
    pub purpose: Option<LeasePurpose>,
    /// Protocol v2: how to run this turn.
    #[contract(optional)]
    pub chat: Option<LeaseChat>,
    pub lease_id: String,
    pub epoch: i64,
    pub run_id: String,
    pub workstream_id: String,
    /// The project the workstream belongs to: its services (`project_services`) are run once per project on a computer.
    #[contract(optional)]
    pub project_id: Option<String>,
    pub adapter: String,
    pub model: String,
    pub task: LeaseTask,
    /// A harness conversation to continue; null starts a fresh session.
    #[contract(optional)]
    pub resume_session_id: Option<Option<String>>,
    /// This run resolves a merge conflict.
    #[contract(optional)]
    pub conflict_fix: Option<bool>,
    /// The approval (`commit_limit`) that lets this one run commit more files than the per-run limit; generated directories stay out.
    #[contract(optional)]
    pub commit_limit_override: Option<String>,
    #[contract(optional)]
    pub tools: Option<Option<AgentToolAccess>>,
    pub profile: Option<LeaseProfile>,
    #[contract(optional)]
    pub billing: Option<LeaseBilling>,
    #[contract(optional)]
    pub broker: Option<LeaseBrokerCapability>,
    #[contract(optional)]
    pub credential: Option<Option<LeaseCredential>>,
    /// The repository's project vault files; ciphertext only.
    #[contract(optional)]
    pub project_files: Option<Vec<LeaseProjectFile>>,
    /// The project's MCP servers granted to this run's agent; absent when the project manages none.
    #[contract(optional)]
    pub mcp: Option<crate::project_mcps::LeaseMcp>,
    #[contract(optional)]
    pub git: Option<LeaseGit>,
    /// Repositories to have read-only at the default branch in the run's workspace, each in a folder of its name (a discovery turn reads every repository of the project).
    #[contract(optional)]
    pub repositories: Option<Vec<LeaseRepository>>,
    /// The checkout is for reading only: the worker never commits or pushes it.
    #[contract(optional)]
    pub read_only: Option<bool>,
    /// The playbook's command that installs dependencies in a fresh checkout; without it the worker works one out from the lockfile.
    #[contract(optional)]
    pub setup: Option<String>,
    /// Work that moved with this workstream and that this computer does not have yet; the worker restores it before the turn.
    #[contract(optional)]
    pub handoff: Option<crate::handoff::LeaseHandoff>,
    pub workspace: LeaseWorkspace,
}

#[view]
pub struct CancelRequest {
    pub run_id: String,
    /// A steering interrupt: a forge workspace keeps and pushes its unfinished work.
    #[contract(optional)]
    pub keep_work: Option<bool>,
}

/// The control plane has how this lease's turn ended, so the worker can forget it. Until then the worker repeats its completion.
#[view]
pub struct CompleteOk {
    pub run_id: String,
    pub lease_id: String,
    pub epoch: i64,
}

/// Workstreams that finished (merged or archived): a `git` transport runtime removes its worktrees for them.
#[view]
pub struct WorkspacesRelease {
    pub workstream_ids: Vec<String>,
}

/// Workstreams that finished (merged, archived or discarded): every runtime
/// that takes leases removes their assignments in the project's services and
/// the containers that were theirs alone.
#[view]
pub struct ServicesRelease {
    pub workstream_ids: Vec<String>,
}

/// Run one playbook command in a workstream's checkout; answered by `workspace.exec.result`.
#[view]
pub struct WorkspaceExec {
    pub request_id: String,
    pub workstream_id: String,
    pub action: String,
    pub command: String,
    #[contract(optional)]
    pub workspace: Option<String>,
    #[contract(optional)]
    pub route: Option<String>,
    pub detached: bool,
    /// Prepare the checkout first; sent only to a runtime that advertised `checkoutOnDemand`.
    #[contract(optional)]
    pub checkout: Option<WorkspaceCheckout>,
}

/// What a runtime needs to prepare a workstream's checkout for one `workspace.exec`; valid for `ttl_ms` from arrival and
/// only for this request, with no way to renew its credential.
#[view]
pub struct WorkspaceCheckout {
    pub lease_id: String,
    pub ttl_ms: i64,
    pub base_branch: String,
    /// The branch tip the control plane recorded; the prepared checkout must hold exactly this commit, or nothing runs. Not checked for the `prepare` action, which runs nothing.
    pub expected_head: Option<String>,
    pub git: LeaseGit,
}

/// Where a `workspace.exec` ran, or why it did not.
#[contract]
pub enum ExecCheckout {
    Existing,
    Prepared,
    NoCheckout,
    CredentialUnavailable,
    Stale,
    Busy,
    Error,
}

/// A line of progress while a `workspace.exec` prepares its checkout.
#[view]
pub struct WorkspaceExecProgress {
    pub request_id: String,
    pub detail: String,
}

/// The PNG a `capture` wrote.
#[view]
pub struct ExecScreenshot {
    pub name: String,
    pub mime_type: String,
    pub data: String,
}

#[view]
pub struct WorkspaceExecResult {
    pub request_id: String,
    pub ok: bool,
    pub detail: String,
    #[contract(optional)]
    pub output: Option<String>,
    #[contract(optional)]
    pub screenshot: Option<ExecScreenshot>,
    /// Absent from a worker that predates on-demand checkouts.
    #[contract(optional)]
    pub checkout: Option<ExecCheckout>,
    /// The command's exit status, when it exited; absent from older workers.
    #[contract(optional)]
    pub exit_code: Option<i64>,
}

/// Run one investigation command through the shell on this computer, outside any checkout; with `stream`, each output
/// line is a `workspace.exec.progress` while it runs.
#[view]
pub struct InvestigateExec {
    pub request_id: String,
    pub command: String,
    /// The target's folder (`~` is this computer's home); absent means home.
    #[contract(optional)]
    pub cwd: Option<String>,
    pub timeout_ms: i64,
    pub stream: bool,
    /// Extra environment for the command.
    #[contract(optional)]
    pub env: Option<std::collections::BTreeMap<String, String>>,
    /// Grant credentials as vault ciphertext, opened into their variables and redacted from output; one that fails to open stops the command.
    #[contract(optional)]
    pub credentials: Option<Vec<InvestigateCredential>>,
}

/// A grant's credential for one investigation command.
#[view]
pub struct InvestigateCredential {
    pub env_var: String,
    pub ciphertext: crate::harness_credentials::CredentialCiphertext,
}

/// Write one approved credential into a file of a run's checkout, sealed to this runtime's key. The worker refuses a path
/// that leaves the worktree or that git tracks, keeps the file out of commits, and reports the path and size, never the value.
#[view]
pub struct CredentialFileWrite {
    pub request_id: String,
    /// The run whose checkout receives the file; it must be running on this worker.
    pub run_id: String,
    /// The credential's name, for the worker's messages.
    pub credential: String,
    /// Relative to the run's worktree.
    pub path: String,
    pub sealed: crate::harness_credentials::SealedBoxEnvelope,
}

/// One operation on a run's virtual desktop (`autopilot desktop <op>`); a screenshot travels as `screenshot`.
#[view]
pub struct DesktopExec {
    pub request_id: String,
    /// The run whose desktop it is; empty for a viewer operation, which names the workstream.
    pub run_id: String,
    /// The workstream whose kept desktop a viewer operation is about; empty from the agent's tool.
    #[contract(default)]
    pub workstream_id: String,
    pub op: String,
    /// Which kind of desktop `start` boots; empty means `macos`.
    #[contract(default)]
    pub kind: String,
    /// The image `start` boots.
    pub image: String,
    /// The operation's arguments (`x`, `y`, `button`, `double`, `text`, `key`, `command`, `path`).
    pub args: serde_json::Map<String, serde_json::Value>,
    pub timeout_ms: i64,
}

/// Delete the kept virtual desktops of workstreams that were merged, archived or discarded.
#[view]
pub struct DesktopsRelease {
    pub workstream_ids: Vec<String>,
}

/// Stop a running `investigate.exec`; it answers with its result so far.
#[view]
pub struct InvestigateStop {
    pub request_id: String,
}

#[view]
pub struct ErrorMessage {
    pub message: String,
}

/// The installed plugins whose worker half this runtime may load, whole: one no longer listed is dropped.
#[view]
pub struct PluginsUpdate {
    pub plugins: Vec<crate::workspace::WorkerPluginPackage>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type")]
pub enum ControlToWorker {
    #[serde(rename = "plugins.update")]
    PluginsUpdate(PluginsUpdate),
    #[serde(rename = "hello.ok")]
    HelloOk(HelloOk),
    #[serde(rename = "vault.update")]
    VaultUpdate(VaultUpdate),
    #[serde(rename = "models.refresh")]
    ModelsRefresh(ModelsRefreshRequest),
    #[serde(rename = "harness.install")]
    HarnessInstall(HarnessInstallRequest),
    #[serde(rename = "lease")]
    Lease(Box<Lease>),
    #[serde(rename = "complete.ok")]
    CompleteOk(CompleteOk),
    #[serde(rename = "cancel")]
    Cancel(CancelRequest),
    #[serde(rename = "run.handoff")]
    RunHandoff(crate::handoff::RunHandoff),
    #[serde(rename = "workspaces.release")]
    WorkspacesRelease(WorkspacesRelease),
    #[serde(rename = "workspace.exec")]
    WorkspaceExec(Box<WorkspaceExec>),
    #[serde(rename = "investigate.exec")]
    InvestigateExec(InvestigateExec),
    #[serde(rename = "investigate.stop")]
    InvestigateStop(InvestigateStop),
    #[serde(rename = "desktop.exec")]
    DesktopExec(DesktopExec),
    #[serde(rename = "phones.holds")]
    PhonesHolds(crate::phones::PhonesHolds),
    #[serde(rename = "phone.exec")]
    PhoneExec(crate::phones::PhoneExec),
    #[serde(rename = "device.link")]
    DeviceLink(crate::reach::DeviceLink),
    #[serde(rename = "devices.made")]
    DevicesMade(crate::made_devices::DevicesMade),
    #[serde(rename = "device.rescue")]
    DeviceRescue(crate::made_devices::DeviceRescue),
    #[serde(rename = "credential.file.write")]
    CredentialFileWrite(CredentialFileWrite),
    #[serde(rename = "desktops.release")]
    DesktopsRelease(DesktopsRelease),
    #[serde(rename = "broker.token.result")]
    BrokerTokenResult(BrokerTokenResult),
    #[serde(rename = "error")]
    Error(ErrorMessage),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn control_messages_read_by_type() {
        let message: ControlToWorker = serde_json::from_value(json!({
            "type": "hello.ok",
            "runtimeId": "rt_local",
            "heartbeatMs": 5000,
            "protocol": 2,
            "approval": { "state": "approved", "fingerprint": null, "keyChanged": false }
        }))
        .unwrap();
        let ControlToWorker::HelloOk(ok) = message else { panic!("hello.ok") };
        assert_eq!(ok.protocol, Some(2));
        assert_eq!(ok.vault, VaultDelivery::default());
        let cancel: ControlToWorker = serde_json::from_value(json!({ "type": "cancel", "runId": "r" })).unwrap();
        assert_eq!(cancel, ControlToWorker::Cancel(CancelRequest { run_id: "r".into(), keep_work: None }));
        let release: ControlToWorker =
            serde_json::from_value(json!({ "type": "workspaces.release", "workstreamIds": ["ws_a"] })).unwrap();
        assert_eq!(
            release,
            ControlToWorker::WorkspacesRelease(WorkspacesRelease { workstream_ids: vec!["ws_a".into()] })
        );
        let token: ControlToWorker = serde_json::from_value(json!({
            "type": "broker.token.result", "requestId": "q", "ok": true, "accessToken": "t", "accountId": "a"
        }))
        .unwrap();
        let ControlToWorker::BrokerTokenResult(token) = token else { panic!("broker.token.result") };
        assert_eq!(token.access_token.as_deref(), Some("t"));
        assert_eq!(token.account_id, Some(Some("a".into())));
    }

    #[test]
    fn a_desktop_request_reads_as_the_control_plane_sends_it() {
        let message: ControlToWorker = serde_json::from_value(json!({
            "type": "desktop.exec",
            "requestId": "q1",
            "runId": "run_1",
            "op": "click",
            "kind": "macos",
            "image": "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest",
            "args": { "x": 10, "y": 20, "double": true },
            "timeoutMs": 120000
        }))
        .unwrap();
        let ControlToWorker::DesktopExec(request) = message else { panic!("desktop.exec") };
        assert_eq!((request.run_id.as_str(), request.op.as_str(), request.kind.as_str(), request.timeout_ms), ("run_1", "click", "macos", 120_000));
        assert_eq!(request.args.get("double"), Some(&json!(true)));
        let older: ControlToWorker = serde_json::from_value(json!({
            "type": "desktop.exec", "requestId": "q2", "runId": "run_1", "op": "status", "image": "img", "args": {}, "timeoutMs": 1000
        }))
        .unwrap();
        let ControlToWorker::DesktopExec(older) = older else { panic!("desktop.exec") };
        assert_eq!(older.kind, "", "a control plane from before kinds sends none");
        assert_eq!(older.workstream_id, "", "the agent's tool names a run, not a workstream");
        let release: ControlToWorker = serde_json::from_value(json!({ "type": "desktops.release", "workstreamIds": ["ws_a"] })).unwrap();
        assert_eq!(release, ControlToWorker::DesktopsRelease(DesktopsRelease { workstream_ids: vec!["ws_a".into()] }));
        let capabilities: WorkerCapabilities = serde_json::from_value(json!({ "adapters": [], "models": [], "cwdWorktrees": true, "desktop": true, "desktopKinds": ["container", "macos"] })).unwrap();
        assert_eq!(capabilities.desktop, Some(true));
        assert_eq!(capabilities.desktop_kinds, Some(vec!["container".into(), "macos".into()]));
    }

    #[test]
    fn a_runtime_reports_account_usage_and_asks_for_a_broker_token() {
        let usage: WorkerToControl = serde_json::from_value(json!({
            "type": "credentials.usage",
            "profiles": [{ "profileId": "hp_1", "usage": {
                "status": "ok", "allowance": "windowed", "subscription": "max", "plan": "Claude Max",
                "windows": [], "stale": false, "detail": null, "fetchedAt": null
            } }]
        }))
        .unwrap();
        let WorkerToControl::CredentialsUsage(usage) = usage else { panic!("credentials.usage") };
        assert_eq!(usage.profiles[0].profile_id, "hp_1");
        let request: WorkerToControl =
            serde_json::from_value(json!({ "type": "broker.token", "requestId": "q", "profileId": "hp_2" })).unwrap();
        assert_eq!(
            request,
            WorkerToControl::BrokerToken(BrokerTokenRequest { request_id: "q".into(), profile_id: "hp_2".into() })
        );
    }

    #[test]
    fn a_lease_git_block_reads_as_mirror_unless_it_says_forge() {
        let mirror = json!({
            "url": "/api/git/repo_1.git", "repoId": "repo_1", "branch": "ws/one", "headSha": "abc",
            "baseRef": null, "pushRef": "refs/autopilot/runs/r", "token": "t"
        });
        let parsed: LeaseGit = serde_json::from_value(mirror.clone()).unwrap();
        assert!(matches!(parsed, LeaseGit::Mirror(_)));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), mirror);

        let forge = json!({
            "mode": "forge", "repoId": "repo_1", "branch": "ws/one", "baseBranch": "main", "expectedHead": null,
            "forge": { "url": "https://forge.example/acme/app.git", "access": null }
        });
        let parsed: LeaseGit = serde_json::from_value(forge.clone()).unwrap();
        let LeaseGit::Forge(workspace) = &parsed else { panic!("forge") };
        assert_eq!(workspace.expected_head, None);
        assert_eq!(serde_json::to_value(&parsed).unwrap(), forge);
    }

    #[test]
    fn a_lease_git_block_carries_a_local_seed_only_when_one_was_sent() {
        let forge = json!({
            "mode": "forge", "repoId": "repo_1", "branch": "ws/one", "baseBranch": "main", "expectedHead": null,
            "forge": { "url": "https://forge.example/acme/app.git", "access": null }, "localSeed": "/Users/me/app"
        });
        let parsed: LeaseGit = serde_json::from_value(forge.clone()).unwrap();
        let LeaseGit::Forge(workspace) = &parsed else { panic!("forge") };
        assert_eq!(workspace.local_seed.as_deref(), Some("/Users/me/app"));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), forge);

        let mirror = json!({
            "url": "/api/git/repo_1.git", "repoId": "repo_1", "branch": "ws/one", "headSha": "abc",
            "baseRef": null, "pushRef": "refs/autopilot/runs/r", "token": "t", "localSeed": "/Users/me/app"
        });
        let LeaseGit::Mirror(workspace) = serde_json::from_value(mirror).unwrap() else { panic!("mirror") };
        assert_eq!(workspace.local_seed.as_deref(), Some("/Users/me/app"));
    }

    #[test]
    fn a_completion_without_the_forge_report_still_reads() {
        let raw = json!({ "type": "complete", "surface": "workstream", "runId": "r", "leaseId": "l", "epoch": 1, "status": "completed", "headSha": "abc" });
        let message: WorkerToControl = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(&message).unwrap(), raw);
        let reported = json!({
            "type": "complete", "surface": "workstream", "runId": "r", "leaseId": "l", "epoch": 1, "status": "completed",
            "headSha": "abc", "diffStat": { "files": 2, "additions": 5, "deletions": 1 }, "changedPaths": ["a.ts"], "mergesCleanly": null
        });
        let message: WorkerToControl = serde_json::from_value(reported.clone()).unwrap();
        assert_eq!(serde_json::to_value(&message).unwrap(), reported);
    }

    #[test]
    fn a_v1_completion_round_trips() {
        let raw = json!({ "type": "design.complete", "runId": "r", "leaseId": "l", "epoch": 1, "status": "completed", "artifact": { "x": 1 } });
        let message: WorkerToControl = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(&message).unwrap(), raw);
    }
}
