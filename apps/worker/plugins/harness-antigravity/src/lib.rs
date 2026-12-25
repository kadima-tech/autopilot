
mod conversations;

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessModel, HarnessModelCatalog};
use autopilot_contracts::project_mcps::ProjectMcpTransport;
use autopilot_worker_kit::autopilot_mcp::{self, json_servers, Servers};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::harness::{definitions_from_json, harness_config_env};
use autopilot_worker_kit::homes::session_home;
use autopilot_worker_kit::sessions::{report_session, SessionFile};
use autopilot_worker_kit::tool_calls::{ToolCallRef, ToolCallResult, ToolCalls};
use autopilot_worker_kit::mcp::{RunMcp, RunMcpServer};
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::private_file;
use autopilot_worker_kit::models::{
    clean_lines, cli_model_catalog, dedupe, default_model_line, from_id, is_bullet, is_list_heading, model_id_str, strip_bullet, ModelProbe,
};
use autopilot_worker_kit::run::{extra_args, harness_exit, harness_model, run_harness, setting, HarnessRun};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult, WorkerHarness, WorkerPlugin};
use regex::Regex;
use serde_json::{json, Value};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-antigravity/definition.json");

pub struct Antigravity;

/// Autopilot's own server in the run's plugin, which has Autopilot's name already.
const OWN_TOOLS: &str = "tools";

fn own_servers() -> anyhow::Result<Servers> {
    json_servers(&home_dir().join(".gemini").join("config").join("mcp_config.json"), "mcpServers")
}

fn entry(server: &RunMcpServer) -> Value {
    match server.transport {
        ProjectMcpTransport::Stdio => json!({ "command": server.command, "args": server.args, "env": server.variables() }),
        ProjectMcpTransport::Http => json!({ "serverUrl": server.url, "headers": server.headers() }),
    }
}

/// A folder to add to the run whose plugin brings its servers; agy reads servers from nowhere else for one run.
async fn plugin_folder(ctx: &AdapterContext, run: &RunMcp) -> anyhow::Result<PathBuf> {
    let folder = session_home(ctx, "agy-tools").await?;
    let plugin = folder.join(".agents").join("plugins").join(autopilot_mcp::NAME);
    let project = run.servers.iter().map(|server| (server.key.clone(), entry(server)));
    let servers: Servers = project.chain(run.autopilot.iter().map(|server| (OWN_TOOLS.to_owned(), entry(server)))).collect();
    for (file, content) in [("plugin.json", json!({ "name": autopilot_mcp::NAME })), ("mcp_config.json", json!({ "mcpServers": servers }))] {
        private_file::write(&plugin.join(file), content.to_string().as_bytes())?;
    }
    Ok(folder)
}

#[async_trait]
impl WorkerHarness for Antigravity {
    fn own_mcp_servers(&self) -> anyhow::Result<Servers> {
        own_servers()
    }

    fn id(&self) -> &'static str {
        "antigravity"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        run(ctx).await
    }

    async fn models(&self, harness: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe) -> Option<anyhow::Result<HarnessModelCatalog>> {
        let env = harness_config_env(self, config_path);
        Some(Ok(cli_model_catalog(harness, &["models".into()], parse_antigravity_models, &env, probe).await))
    }

    async fn export_session(&self, ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
        let (scratch, session_id) = (session_home(ctx, "agy-moved").await?, session_id.to_owned());
        tokio::task::spawn_blocking(move || conversations::export(&conversations::dir(), &scratch, &session_id)).await?
    }

    async fn import_session(&self, ctx: &AdapterContext, session_id: &str, _from: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
        let (scratch, checkout) = (session_home(ctx, "agy-moved").await?, tokio::fs::canonicalize(&ctx.worktree).await?);
        let (session_id, files) = (session_id.to_owned(), files.to_vec());
        tokio::task::spawn_blocking(move || conversations::import(&conversations::dir(), &scratch, &session_id, &checkout, &files)).await?
    }
}

pub fn plugin() -> WorkerPlugin {
    WorkerPlugin { id: "autopilot.harness-antigravity", definitions: definitions_from_json(DEFINITION), harnesses: vec![Arc::new(Antigravity)] }
}

/// `agy models` output has changed between releases: accept a bulleted list and bare ids.
pub fn parse_antigravity_models(text: &str) -> Vec<HarnessModel> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.:/@+-]*$").unwrap());
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z ]+:$").unwrap());
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\(default\)").unwrap());
    let mut models = Vec::new();
    for raw in clean_lines(text) {
        if is_list_heading(&raw) || default_model_line(&raw).is_some() {
            continue;
        }
        let line = if is_bullet(&raw) { strip_bullet(&raw) } else { raw.clone() };
        if line.is_empty() || line.contains("  ") || line.contains("\t\t") || LABEL.is_match(&line) {
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or_default();
        let first = first.strip_suffix("(default)").or_else(|| first.strip_suffix("(DEFAULT)")).unwrap_or(first);
        let Some(id) = model_id_str(first).filter(|id| ID.is_match(id)) else { continue };
        let mut model = from_id(&id, Some(&id));
        if MARK.is_match(&line) {
            model.default = Some(true);
        }
        models.push(model);
    }
    dedupe(models)
}

pub(crate) struct Stream {
    pub last_text: String,
    pub last_error: String,
    pub tools: ToolCalls,
    message: String,
}

impl Stream {
    pub(crate) fn new(tools: ToolCalls) -> Self {
        Self { last_text: String::new(), last_error: String::new(), tools, message: String::new() }
    }
}

async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("antigravity", "agy");
    let mode = setting(ctx, "mode").unwrap_or_else(|| "accept-edits".into());
    let effort = setting(ctx, "effort").unwrap_or_else(|| "medium".into());
    let model = harness_model(ctx, "antigravity");
    // agy creates a log directory under its home on startup and dies on a read-only one.
    let home = session_home(ctx, "agy-home").await?;
    let mut args: Vec<String> = vec![
        "-p".into(),
        ctx.prompt.combined.clone(),
        "--mode".into(),
        mode.clone(),
        "--effort".into(),
        effort.clone(),
        "--output-format".into(),
        "stream-json".into(),
        "--log-file".into(),
        home.join("agy.log").display().to_string(),
    ];
    if let Some(model) = model {
        args.extend(["--model".into(), model]);
    }
    if let Some(session) = ctx.resume_session_id.as_ref() {
        if conversations::dir().join(conversations::file(session)).is_file() {
            args.extend(["--conversation".into(), session.clone()]);
        } else {
            ctx.progress("The earlier Antigravity conversation is not on this computer; starting a new one.");
        }
    }
    args.push("--dangerously-skip-permissions".into());
    let tool_env = agent_tool_env(ctx).await?;
    let own = own_servers().unwrap_or_default();
    let mut mcp = RunMcp::for_run(ctx, &tool_env, &own);
    mcp.keep_clear_of(&[OWN_TOOLS.to_owned()]);
    if autopilot_mcp::own(&own).is_some() {
        // agy names a plugin's server after the plugin, so ours would stand beside the user's entry; theirs acts for the run by itself.
        mcp.autopilot = None;
    }
    if mcp.all().next().is_some() {
        args.extend(["--add-dir".into(), plugin_folder(ctx, &mcp).await?.display().to_string()]);
    }
    args.extend(extra_args(ctx));
    let env = merged(merged(process_env(), tool_env), [("NO_COLOR", "1"), ("CI", "1")]);

    ctx.step(format!("Starting Antigravity ({mode}, effort {effort})"), 1, 3);
    let mut stream = Stream::new(ToolCalls::new());
    let mut on_line = |line: &str| handle_line(ctx, &mut stream, line);
    let result = run_harness(
        ctx,
        HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    if result.code != 0 {
        return Err(harness_exit(&result, "agy", &stream.last_error));
    }
    finalize_run(ctx, &stream.last_text, stream.tools.count, "Antigravity finished without file changes.").await
}

pub(crate) fn handle_line(ctx: &AdapterContext, stream: &mut Stream, line: &str) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        if !line.trim().is_empty() {
            say(ctx, stream, line.trim(), false);
        }
        return;
    };
    let text = |path: &str| event.pointer(path).and_then(Value::as_str).filter(|text| !text.trim().is_empty());
    match text("/event").unwrap_or_default() {
        "init" => {
            if let Some(session) = text("/conversation_id") {
                report_session(ctx, session);
            }
        }
        "step_update" => step(ctx, stream, &event["step_update"]),
        "result" => {
            if let Some(answer) = text("/result/response") {
                stream.last_text = answer.trim().to_owned();
            }
            if let Some(error) = text("/result/error") {
                stream.last_error = error.to_owned();
                ctx.emit("agent.message", json!({ "text": format!("Error: {error}") }));
            }
        }
        _ => {}
    }
}

fn say(ctx: &AdapterContext, stream: &mut Stream, text: &str, partial: bool) {
    stream.last_text = text.to_owned();
    ctx.emit("agent.message", json!({ "text": text, "partial": partial }));
}

fn step(ctx: &AdapterContext, stream: &mut Stream, step: &Value) {
    static EXIT_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Command exited with code (-?\d+)").unwrap());
    let text = |key: &str| step.get(key).and_then(Value::as_str).unwrap_or_default();
    let state = text("state");
    let active = state == "ACTIVE";
    match text("step_type") {
        "agent_response" => {
            stream.message.push_str(text("text_delta"));
            let message = stream.message.trim().to_owned();
            if !message.is_empty() {
                say(ctx, stream, &message, active);
            }
            if !active {
                stream.message.clear();
            }
        }
        "tool" => {
            let info = &step["tool_info"];
            let call = ToolCallRef { call_id: step.get("step_index").map(Value::to_string), name: Some(text("tool_name").to_owned()), args: info.get("parameters").cloned() };
            if active {
                stream.tools.started(ctx, call, None);
                return;
            }
            let output = info.get("output").and_then(Value::as_str).unwrap_or_default();
            let result = ToolCallResult {
                ok: Some(state == "DONE" && !output.starts_with("Command failed to run")),
                output: Some(output.into()),
                exit_code: EXIT_CODE.captures(output).and_then(|found| found[1].parse().ok()),
                duration_ms: step.get("duration_seconds").and_then(Value::as_f64).map(|seconds| seconds * 1000.0),
                ..Default::default()
            };
            stream.tools.completed(ctx, call, result, None);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_worker_kit::testing;
    use autopilot_worker_kit::tools::command_file;

    #[test]
    fn a_turn_is_read_from_the_stream() {
        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let mut ctx = autopilot_worker_kit::testing::context_with(Path::new("/repo"), sink.clone());
        ctx.resume_session_id = Some("c-1".into());
        let mut stream = Stream::new(ToolCalls::new());
        let step = |step: Value| json!({ "event": "step_update", "step_update": step });
        for line in [
            json!({ "event": "init", "conversation_id": "c-1", "init": { "cwd": "/repo" } }),
            step(json!({ "step_index": 3, "state": "DONE", "step_type": "agent_response", "usage": {} })),
            step(json!({ "step_index": 4, "state": "ACTIVE", "step_type": "tool", "tool_name": "run_command", "tool_info": { "parameters": { "CommandLine": "ls" } } })),
            step(json!({ "step_index": 4, "state": "DONE", "step_type": "tool", "tool_name": "run_command", "duration_seconds": 0.2, "tool_info": { "parameters": { "CommandLine": "ls" }, "output": "Command exited with code 2.\n\nCommand output:\nno\n" } })),
            step(json!({ "step_index": 5, "state": "ACTIVE", "step_type": "agent_response", "text_delta": "It is" })),
            step(json!({ "step_index": 5, "state": "DONE", "step_type": "agent_response", "text_delta": " done.\n" })),
            json!({ "event": "result", "result": { "status": "SUCCESS", "response": "It is done.\n" } }),
        ] {
            handle_line(&ctx, &mut stream, &line.to_string());
        }
        let events: Vec<(String, Value)> = sink.events.lock().unwrap().iter().map(|(kind, payload)| (kind.clone(), Value::Object(payload.clone()))).collect();
        let event = |kind: &str, payload: Value| (kind.to_owned(), payload);
        assert_eq!(
            events,
            [
                event("session.started", json!({ "sessionId": "c-1", "resumable": true, "resumed": true })),
                event("tool.call", json!({ "name": "run_command", "args": { "CommandLine": "ls" }, "ok": true, "output": "", "callId": "4", "phase": "started" })),
                event("tool.call", json!({ "name": "run_command", "args": {}, "ok": true, "output": "Command exited with code 2.\n\nCommand output:\nno\n", "phase": "completed", "callId": "4", "durationMs": 200, "exitCode": 2 })),
                event("agent.message", json!({ "text": "It is", "partial": true })),
                event("agent.message", json!({ "text": "It is done.", "partial": false })),
            ]
        );
        assert_eq!((stream.last_text.as_str(), stream.tools.count), ("It is done.", 1));

        handle_line(&ctx, &mut stream, &json!({ "event": "result", "result": { "status": "ERROR", "response": "", "error": "no quota left" } }).to_string());
        assert_eq!((stream.last_error.as_str(), stream.last_text.as_str()), ("no quota left", "It is done."));
    }

    #[test]
    fn a_bulleted_or_bare_list_is_accepted() {
        let models = parse_antigravity_models("Available models\n- gemini-3-pro\ngemini-3-flash\nSome prose:  here\n");
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gemini-3-pro", "gemini-3-flash"]);
    }

    #[tokio::test]
    async fn the_runs_plugin_has_exactly_the_runs_servers() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = testing::context(dir.path());
        ctx.workspace_kind = autopilot_contracts::chat::ChatWorkspace::Scratch;
        ctx.mcp = Some(testing::project_servers());
        let run = RunMcp::for_run(&ctx, &testing::run_tools(), &Servers::new());
        let folder = plugin_folder(&ctx, &run).await.unwrap();
        let plugin = folder.join(".agents/plugins/autopilot");
        let read = |name: &str| serde_json::from_slice::<Value>(&std::fs::read(plugin.join(name)).unwrap()).unwrap();
        assert_eq!(read("plugin.json"), json!({ "name": "autopilot" }));
        let expected = json!({
            "notes": { "command": "npx", "args": ["notes"], "env": { "NOTES_KEY": "key-1" } },
            "tracker": { "serverUrl": "https://tracker.example/mcp", "headers": { "Authorization": "Bearer token-1" } },
            "tools": { "command": command_file(Path::new("/run/bin")), "args": ["mcp"], "env": {} },
        });
        assert_eq!(read("mcp_config.json"), json!({ "mcpServers": expected }));
    }
}
