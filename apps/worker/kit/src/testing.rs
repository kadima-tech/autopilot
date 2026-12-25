
use std::path::Path;
use std::sync::{Arc, Mutex};

use autopilot_contracts::chat::ChatWorkspace;
use autopilot_contracts::project_mcps::ProjectMcpTransport;
use autopilot_contracts::prompt_parts::ComposedPrompt;
use autopilot_contracts::views::ReportedRunUsage;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::context::{AdapterContext, RunCredential, RunSink, Task};
use crate::env::Env;
use crate::mcp::{RunMcp, RunMcpServer};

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

/// Writes a program for a test to run. Another process writes it: Linux refuses to run a file that a command this process is starting still holds open for writing.
#[cfg(unix)]
pub fn script(path: &Path, text: &str) {
    let written = std::process::Command::new("/bin/sh").args(["-c", "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\""]).arg(path).arg(text).status().unwrap();
    assert!(written.success(), "{} was not written", path.display());
    // macOS checks a new executable the first time it runs, which can outlast a command's time limit.
    std::process::Command::new(path).output().unwrap();
}

pub fn context(worktree: &Path) -> AdapterContext {
    context_with(worktree, Arc::new(Recorded::default()))
}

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

pub fn run_tools() -> Env {
    Env::from([(crate::tools::RUN_TOOLS_ENV.to_owned(), "/run/bin".to_owned())])
}

/// A project's servers as a role is given them: Notes is a command with a secret, Tracker is remote with a token.
pub fn project_servers() -> RunMcp {
    let server = |id: &str, name: &str, transport, env: (&str, &str)| RunMcpServer {
        id: id.into(),
        key: name.to_lowercase(),
        name: name.into(),
        transport,
        command: None,
        args: Vec::new(),
        url: None,
        env: vec![(env.0.into(), env.1.into())],
    };
    let notes = RunMcpServer { command: Some("npx".into()), args: vec!["notes".into()], ..server("pmcp_notes", "Notes", ProjectMcpTransport::Stdio, ("NOTES_KEY", "key-1")) };
    let tracker = RunMcpServer { url: Some("https://tracker.example/mcp".into()), ..server("pmcp_tracker", "Tracker", ProjectMcpTransport::Http, ("TRACKER_TOKEN", "token-1")) };
    RunMcp { servers: vec![notes, tracker], ..Default::default() }
}

/// A run with a vault credential keeps its harness's home of its own, so a test never touches the user's.
pub fn context_with_own_home(worktree: &Path, adapter: &str, config_dir_env: &str) -> AdapterContext {
    let mut ctx = context(worktree);
    ctx.workspace_kind = ChatWorkspace::Scratch;
    ctx.credential = Some(RunCredential { profile_id: "hp".into(), kind: "token".into(), env_var: "TEST_TOKEN".into(), value: "x".into() });
    let profile = json!({ "id": "hp", "name": "p", "adapter": adapter, "settings": {}, "files": {}, "configDirEnv": config_dir_env });
    ctx.profile = Some(serde_json::from_value(profile).unwrap());
    ctx
}
