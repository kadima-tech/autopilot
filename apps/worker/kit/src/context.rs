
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

pub trait RunSink: Send + Sync {
    fn emit(&self, kind: &str, payload: Map<String, Value>);
    fn report_usage(&self, usage: ReportedRunUsage);
    fn log(&self, message: &str);
    /// The run is about to continue on another computer, so what it has not committed moves as it is.
    fn leaving(&self) -> bool {
        false
    }
}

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
    pub design: Option<DesignHandoffReference>,
}

pub struct AdapterContext {
    pub run_id: String,
    pub workspace_kind: ChatWorkspace,
    pub read_only_checkout: bool,
    pub prompt: ComposedPrompt,
    pub workstream_id: Option<String>,
    pub worktree: PathBuf,
    pub tools: Option<AgentToolAccess>,
    pub tool_grants: Vec<LeaseToolGrant>,
    pub resume_session_id: Option<String>,
    pub profile: Option<LeaseProfile>,
    pub mcp: Option<crate::mcp::RunMcp>,
    pub credential: Option<RunCredential>,
    pub git_env: Vec<(String, String)>,
    pub git_config: Vec<(String, String)>,
    pub service_env: Vec<(String, String)>,
    pub billing: Option<LeaseBilling>,
    pub broker: Option<LeaseBrokerCapability>,
    pub control_base: Option<String>,
    pub branch: String,
    pub base_branch: Option<String>,
    pub workstream_branch: Option<String>,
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

    pub fn progress(&self, message: impl Into<String>) {
        self.emit("run.progress", serde_json::json!({ "message": message.into() }));
    }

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

    pub fn attachment_paths(&self) -> Vec<String> {
        self.task.attachments.iter().filter_map(|attachment| attachment.path.as_ref()).map(|path| path.display().to_string()).collect()
    }

    pub fn guardrails(&self) -> bool {
        self.tools.as_ref().and_then(|tools| tools.approval_url.as_deref()).is_some_and(|url| !url.is_empty())
    }

    pub fn profile_source(&self) -> Option<&str> {
        self.profile.as_ref().and_then(|profile| profile.source_path.as_ref()).and_then(|source| source.as_deref())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AdapterResult {
    pub summary: String,
    pub reply: Option<String>,
}
