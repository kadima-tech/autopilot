//! Helpers for testing a harness without a lease: a context over a directory
//! and a sink that records what the run emitted.

use std::path::Path;
use std::sync::{Arc, Mutex};

use autopilot_contracts::chat::ChatWorkspace;
use autopilot_contracts::prompt_parts::ComposedPrompt;
use autopilot_contracts::views::ReportedRunUsage;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::context::{AdapterContext, RunSink, Task};

/// Everything a run sent through its sink.
#[derive(Default)]
pub struct Recorded {
    pub events: Mutex<Vec<(String, Map<String, Value>)>>,
    pub usage: Mutex<Vec<ReportedRunUsage>>,
    pub logs: Mutex<Vec<String>>,
}

impl RunSink for Recorded {
    fn emit(&self, kind: &str, payload: Map<String, Value>) {
        self.events.lock().unwrap().push((kind.to_owned(), payload));
    }
    fn report_usage(&self, usage: ReportedRunUsage) {
        self.usage.lock().unwrap().push(usage);
    }
    fn log(&self, message: &str) {
        self.logs.lock().unwrap().push(message.to_owned());
    }
}

/// A git-worktree run over `worktree` with no tools, profile or credential.
pub fn context(worktree: &Path) -> AdapterContext {
    context_with(worktree, Arc::new(Recorded::default()))
}

/// The same, recording into `sink`.
pub fn context_with(worktree: &Path, sink: Arc<dyn RunSink>) -> AdapterContext {
    AdapterContext {
        run_id: "run_test".into(),
        workspace_kind: ChatWorkspace::GitWorktree,
        read_only_checkout: false,
        prompt: ComposedPrompt { system: "rules".into(), task: "task".into(), combined: "rules\n\ntask".into() },
        workstream_id: Some("ws_test".into()),
        worktree: worktree.to_path_buf(),
        tools: None,
        tool_grants: Vec::new(),
        resume_session_id: None,
        profile: None,
        mcp: None,
        credential: None,
        git_env: Vec::new(),
        git_config: Vec::new(),
        service_env: Vec::new(),
        billing: None,
        broker: None,
        control_base: None,
        branch: "autopilot/test".into(),
        base_branch: Some("main".into()),
        workstream_branch: None,
        commit_limit_override: None,
        model: String::new(),
        task: Task { title: "Test task".into(), objective: "Do the thing".into(), risk: "low".into(), attachments: Vec::new(), design: None },
        sink,
        cancel: CancellationToken::new(),
    }
}
