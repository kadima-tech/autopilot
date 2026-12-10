//! One run as a harness sees it.

use std::path::PathBuf;
use std::sync::Arc;

use autopilot_contracts::attachments::AttachmentData;
use autopilot_contracts::chat::ChatWorkspace;
use autopilot_contracts::credential_broker::{LeaseBilling, LeaseBrokerCapability};
use autopilot_contracts::design_review::DesignHandoffReference;
use autopilot_contracts::prompt_parts::ComposedPrompt;
use autopilot_contracts::tools::LeaseToolGrant;
use autopilot_contracts::views::ReportedRunUsage;
use autopilot_contracts::worker::{AgentToolAccess, LeaseProfile};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

/// Where a run's events, usage readings and log lines go. The worker's lease
/// runner implements it; every path through it is redacted there.
pub trait RunSink: Send + Sync {
    fn emit(&self, kind: &str, payload: Map<String, Value>);
    /// A partial consumption reading as the harness reports it; the runner
    /// merges them and adds the measured duration.
    fn report_usage(&self, usage: ReportedRunUsage);
    fn log(&self, message: &str);
}

/// One decrypted credential for exactly one run.
///
/// The value lives here and in the harness child's environment for the turn.
/// It is never written to a log, event, file or another process; the runner
/// redacts it from everything that leaves.
#[derive(Clone)]
pub struct RunCredential {
    pub profile_id: String,
    pub kind: String,
    pub env_var: String,
    pub value: String,
}

impl std::fmt::Debug for RunCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunCredential").field("profile_id", &self.profile_id).field("env_var", &self.env_var).finish_non_exhaustive()
    }
}

/// An attachment as the worker sees it: bytes plus the path it was written to.
#[derive(Debug, Clone)]
pub struct TaskAttachment {
    pub data: AttachmentData,
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Task {
    pub title: String,
    pub objective: String,
    pub risk: String,
    pub attachments: Vec<TaskAttachment>,
    /// Approved, pinned design reference materialised into the worktree.
    pub design: Option<DesignHandoffReference>,
}

/// Everything one run gives its harness.
pub struct AdapterContext {
    pub run_id: String,
    /// A scratch directory has no repository: harness state lives in it and nothing is committed.
    pub workspace_kind: ChatWorkspace,
    /// A checkout the agent only reads and runs things in (a canvas turn's): what it leaves is never committed.
    pub read_only_checkout: bool,
    /// The run's prompt, composed from the lease's prompt parts.
    pub prompt: ComposedPrompt,
    /// Workstream this run belongs to; harness state is scoped to it.
    pub workstream_id: Option<String>,
    pub worktree: PathBuf,
    /// Run-scoped tool access; `None` when the run has no tools.
    pub tools: Option<AgentToolAccess>,
    /// Tool verbs the `autopilot` command accepts; anything else is refused.
    pub tool_grants: Vec<LeaseToolGrant>,
    /// Harness conversation to continue, when the workstream has one.
    pub resume_session_id: Option<String>,
    /// Imported harness configuration to apply, if the task selected one.
    pub profile: Option<LeaseProfile>,
    /// The project's MCP servers granted to this run's agent, opened. `None`
    /// when the project manages none: the harness keeps its own configuration.
    pub mcp: Option<crate::mcp::RunMcp>,
    /// The profile's vault credential, decrypted for this run only. Adapters
    /// put `env_var=value` in the harness child's environment and must not
    /// link an ambient login when it is present.
    pub credential: Option<RunCredential>,
    /// Git environment for this run's checkout: the forge credential delivered
    /// in the lease, or the control plane's lease token. Applied to every
    /// harness child by `run_harness`, never written to a git config file.
    pub git_env: Vec<(String, String)>,
    /// Per-command git config entries that go with `git_env`, through
    /// `GIT_CONFIG_*` variables alone.
    pub git_config: Vec<(String, String)>,
    /// The project's services this run was given (`services` in the worker):
    /// each one's connection variables, with this workstream's own
    /// credentials. Applied to every harness child by `run_harness`.
    pub service_env: Vec<(String, String)>,
    /// How this run pays; absent on an older control plane.
    pub billing: Option<LeaseBilling>,
    /// A lease-bound capability to mint a short-lived subscription token.
    pub broker: Option<LeaseBrokerCapability>,
    /// HTTP base of the control plane, for the mint endpoint and tool URLs.
    pub control_base: Option<String>,
    pub branch: String,
    /// Branch the workstream will merge into (main, master, …).
    pub base_branch: Option<String>,
    /// Workstream branch this run branch was forked from.
    pub workstream_branch: Option<String>,
    /// The approval that lets this run commit past the per-run file limit.
    pub commit_limit_override: Option<String>,
    pub model: String,
    pub task: Task,
    pub sink: Arc<dyn RunSink>,
    pub cancel: CancellationToken,
}

impl AdapterContext {
    pub fn emit(&self, kind: &str, payload: Value) {
        let payload = match payload {
            Value::Object(map) => map,
            other => {
                let mut map = Map::new();
                map.insert("value".to_owned(), other);
                map
            }
        };
        self.sink.emit(kind, payload);
    }

    /// `run.progress` with a message only.
    pub fn progress(&self, message: impl Into<String>) {
        self.emit("run.progress", serde_json::json!({ "message": message.into() }));
    }

    /// `run.progress` with a step of a total.
    pub fn step(&self, message: impl Into<String>, step: u32, total: u32) {
        self.emit("run.progress", serde_json::json!({ "message": message.into(), "step": step, "total": total }));
    }

    pub fn log(&self, message: &str) {
        self.sink.log(message);
    }

    pub fn is_scratch(&self) -> bool {
        self.workspace_kind == ChatWorkspace::Scratch
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// The paths of the run's attached images, as written into the worktree.
    pub fn attachment_paths(&self) -> Vec<String> {
        self.task.attachments.iter().filter_map(|attachment| attachment.path.as_ref()).map(|path| path.display().to_string()).collect()
    }

    pub fn profile_source(&self) -> Option<&str> {
        self.profile.as_ref().and_then(|profile| profile.source_path.as_ref()).and_then(|source| source.as_deref())
    }
}

/// What a harness reports when its turn ends.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AdapterResult {
    pub summary: String,
    /// The harness's own final message, unabridged and without a fallback.
    pub reply: Option<String>,
}
