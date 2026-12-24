//! `--verbose` is required: Claude Code refuses `--output-format stream-json` without it.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::homes::{harness_home, link_into, session_home, Link};
use autopilot_worker_kit::autopilot_mcp::{json_servers, Servers};
use autopilot_worker_kit::json::str_of;
use autopilot_worker_kit::mcp::RunMcp;
use autopilot_worker_kit::process::fits_command_line;
use autopilot_worker_kit::profile::apply_profile;
use autopilot_worker_kit::run::{credential_env, extra_args, harness_exit, harness_model, list_setting, run_harness, setting, vault_credential, HarnessRun};
use autopilot_worker_kit::sessions::{read_below, write_below, SessionFile};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult, Env};
use autopilot_contracts::events::LineRange;
use autopilot_worker_kit::tool_calls::{edit_from_hunks, edit_from_strings, worktree_path, PatchHunk, ToolCallRef, ToolCallResult, ToolCalls};
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::approvals::claude_run_settings;
use crate::credentials::{ambient_config_dir, app_state_file, claude_run_config_env, config_dir};

/// Claude Code's sign-in, which an overlay home leaves out when the run brings its own credential.
const SIGN_IN_FILES: &[&str] = &[".credentials.json", ".claude.json"];

/// An inherited API key would silently switch the run from the account the platform chose to API billing.
const API_KEY_ENV: &str = "ANTHROPIC_API_KEY";

/// The model Claude Code names on the assistant turns it writes itself.
const SYNTHETIC_MODEL: &str = "<synthetic>";

const NON_INTERACTIVE_PERMISSION_MODES: [&str; 4] = ["acceptEdits", "bypassPermissions", "dontAsk", "plan"];

pub(crate) struct Stream {
    pub last_text: String,
    pub last_error: String,
    pub tools: ToolCalls,
    pub resume_missing: bool,
    permission_mode: String,
    resuming: bool,
    started: bool,
}

impl Stream {
    pub(crate) fn new(permission_mode: &str, resuming: bool, tools: ToolCalls) -> Self {
        Self {
            last_text: String::new(),
            last_error: String::new(),
            tools,
            resume_missing: false,
            permission_mode: permission_mode.to_owned(),
            resuming,
            started: false,
        }
    }
}

pub fn default_permission_mode(ctx: &AdapterContext) -> &'static str {
    if ctx.guardrails() {
        "acceptEdits"
    } else {
        "bypassPermissions"
    }
}

pub async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("claude", "claude");
    let configured = setting(ctx, "permissionMode");
    let permission_mode =
        configured.filter(|mode| NON_INTERACTIVE_PERMISSION_MODES.contains(&mode.as_str())).unwrap_or_else(|| default_permission_mode(ctx).into());
    let model = harness_model(ctx, "claude");
    let allowed = list_setting(ctx, "allowedTools");
    let disallowed = list_setting(ctx, "disallowedTools");

    let mut args: Vec<String> = vec!["-p".into(), ctx.prompt.task.clone()];
    if let Some(session) = ctx.resume_session_id.as_ref() {
        args.extend(["--resume".into(), session.clone()]);
    }
    args.extend([
        "--append-system-prompt".into(),
        ctx.prompt.system.clone(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--permission-mode".into(),
        permission_mode.clone(),
    ]);
    if let Some(model) = model.as_ref() {
        args.extend(["--model".into(), model.clone()]);
    }
    if !allowed.is_empty() {
        args.push("--allowedTools".into());
        args.extend(allowed);
    }
    if !disallowed.is_empty() {
        args.push("--disallowedTools".into());
        args.extend(disallowed);
    }
    args.extend(extra_args(ctx));

    let using_vault = vault_credential(ctx);
    let run_files = session_home(ctx, "claude-run").await?;
    let profile_env = apply_profile(ctx).await?;
    let tool_env = agent_tool_env(ctx).await?;
    let homes = homes(ctx, &profile_env).await?;
    let mcp = RunMcp::of_run(ctx.mcp.as_ref(), &tool_env, &own_mcp_servers(&homes.config).unwrap_or_default());
    let settings = claude_run_settings(ctx, mcp.autopilot.as_ref().map(|server| server.key.as_str()));
    let settings_file = run_files.join("autopilot-settings.json");
    tokio::fs::write(&settings_file, settings.to_string()).await?;
    args.extend(["--settings".into(), settings_file.display().to_string()]);
    if ctx.mcp.is_some() || mcp.autopilot.is_some() {
        args.extend(mcp.claude_args(&run_files).await?);
    }
    if let Some(project) = ctx.mcp.as_ref() {
        ctx.progress(project.summary());
    }
    // A long system prompt does not fit on a Windows command line.
    if !fits_command_line(&binary, &args) {
        if let Some(at) = args.iter().position(|arg| arg == "--append-system-prompt") {
            let prompt_file = run_files.join("autopilot-system-prompt.md");
            tokio::fs::write(&prompt_file, &args[at + 1]).await?;
            args[at] = "--append-system-prompt-file".into();
            args[at + 1] = prompt_file.display().to_string();
        }
    }
    let Homes { config: config_home, sign_in: credential_source, linked } = homes;
    if !linked.is_empty() {
        ctx.progress(format!("Claude credentials linked: {}", linked.join(", ")));
    }
    if let Some(credential) = ctx.credential.as_ref() {
        ctx.progress(format!("Using the profile credential {}; no local Claude sign-in is read.", credential.env_var));
    }

    let store = if using_vault { config_home.clone() } else { credential_source };
    let mut env = merged(
        merged(merged(merged(merged(process_env(), profile_env), tool_env), credential_env(ctx, "claude")), claude_run_config_env(&config_home, &store)),
        [("NO_COLOR", "1"), ("CI", "1"), ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")],
    );
    if ctx.credential.as_ref().is_none_or(|credential| credential.env_var != API_KEY_ENV) {
        env.remove(API_KEY_ENV);
    }

    ctx.step(format!("Starting Claude Code ({})", model.as_deref().unwrap_or("default model")), 1, 3);

    let mut stream = Stream::new(&permission_mode, ctx.resume_session_id.is_some(), ToolCalls::new());
    let mut on_line = |line: &str| handle_line(ctx, &mut stream, line);
    let mut result = run_harness(
        ctx,
        HarnessRun { binary: binary.clone(), args: args.clone(), cwd: ctx.worktree.clone(), env: env.clone(), idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    if stream.resume_missing && !result.aborted {
        ctx.progress("The earlier Claude session is not on this computer; starting a new one.");
        if let Some(at) = args.iter().position(|arg| arg == "--resume") {
            args.drain(at..at + 2);
        }
        stream = Stream::new(&permission_mode, false, ToolCalls::new());
        let mut on_line = |line: &str| handle_line(ctx, &mut stream, line);
        result = run_harness(
            ctx,
            HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
        )
        .await?;
    }
    if result.code != 0 {
        return Err(harness_exit(&result, "claude", &stream.last_error));
    }
    if !stream.last_error.is_empty() {
        ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
    }
    finalize_run(ctx, &stream.last_text, stream.tools.count, "Claude Code finished without file changes.").await
}

pub(crate) fn own_mcp_servers(config: &Path) -> anyhow::Result<Servers> {
    json_servers(&app_state_file(config), "mcpServers")
}

struct Homes {
    config: PathBuf,
    sign_in: PathBuf,
    linked: Vec<String>,
}

async fn homes(ctx: &AdapterContext, profile_env: &Env) -> anyhow::Result<Homes> {
    let using_vault = vault_credential(ctx);
    let sign_in = match ctx.profile_source().map(|source| config_dir(Path::new(source))) {
        Some(source) if source.exists() => source,
        _ => ambient_config_dir(),
    };
    let Some(config) = profile_env.get("CLAUDE_CONFIG_DIR").map(PathBuf::from) else {
        let config = harness_home(ctx, "claude-home", &sign_in, SIGN_IN_FILES, using_vault).await?;
        return Ok(Homes { config, sign_in, linked: Vec::new() });
    };
    let mut credentials = Vec::new();
    if !using_vault {
        credentials.push(Link::file(app_state_file(&sign_in)));
        if ctx.profile_source().is_none() {
            credentials.push(Link::file(sign_in.join("settings.json")));
        }
    }
    let linked = link_into(&config, &credentials).await?;
    Ok(Homes { config, sign_in, linked })
}

/// Claude Code cuts a longer folder name and adds a hash; it looks a session up in every folder, so the hash is not needed.
const PROJECT_NAME_CHARS: usize = 200;

async fn projects_dir(ctx: &AdapterContext) -> anyhow::Result<PathBuf> {
    Ok(homes(ctx, &apply_profile(ctx).await?).await?.config.join("projects"))
}

fn transcript(session_id: &str) -> String {
    format!("{session_id}.jsonl")
}

pub(crate) async fn export_session(ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
    let Ok(projects) = std::fs::read_dir(projects_dir(ctx).await?) else { return Ok(Vec::new()) };
    let held = projects.flatten().map(|entry| entry.path()).filter_map(|dir| Some((std::fs::metadata(dir.join(transcript(session_id))).ok()?.modified().ok()?, dir)));
    let Some((_, dir)) = held.max() else { return Ok(Vec::new()) };
    let mut files = read_below(&dir, Path::new(&transcript(session_id)))?;
    files.extend(read_below(&dir, Path::new(session_id))?);
    Ok(files)
}

/// The transcript is kept as it is: Claude Code reads the folder from its own process, and thinking blocks are signed.
pub(crate) async fn import_session(ctx: &AdapterContext, session_id: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
    if !files.iter().any(|file| file.path == transcript(session_id)) {
        return Ok(false);
    }
    let checkout = tokio::fs::canonicalize(&ctx.worktree).await?.display().to_string();
    let name: String = checkout.chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).take(PROJECT_NAME_CHARS).collect();
    write_below(&projects_dir(ctx).await?.join(name), files)?;
    Ok(true)
}

static EXIT_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Exit code (\d+)").unwrap());

fn event_time(event: &Value) -> Option<f64> {
    event.get("timestamp").and_then(Value::as_str).and_then(autopilot_contracts::js::parse_date_ms)
}

/// `structured` is the result object Claude sends beside the content block.
fn tool_result(call: Option<(&str, &Map<String, Value>)>, block: &Value, structured: Option<&Value>, worktree: &Path) -> ToolCallResult {
    let failed = autopilot_contracts::js::truthy(block.get("is_error"));
    let mut result = ToolCallResult { ok: Some(!failed), output: block.get("content").cloned(), ..Default::default() };
    let Some((name, args)) = call else { return result };
    let detail = structured.filter(|value| value.is_object());
    let field = |key: &str| detail.and_then(|d| d.get(key)).filter(|v| !v.is_null());
    let raw_path = field("filePath").or(args.get("file_path")).map(|v| str_of(Some(v))).unwrap_or_default();
    let file = worktree_path(worktree, &raw_path);

    if name == "Bash" {
        let reported = failed.then(|| block.get("content").and_then(Value::as_str).and_then(|text| EXIT_CODE.captures(text).map(|caps| caps[1].to_owned()))).flatten();
        if let Some(code) = reported {
            result.exit_code = code.parse().ok();
        } else if !failed && !autopilot_contracts::js::truthy(args.get("run_in_background")) {
            result.exit_code = Some(0.0);
        }
    }
    if name == "Read" {
        let start = field("file").and_then(|f| f.get("startLine")).and_then(Value::as_f64);
        let lines = field("file").and_then(|f| f.get("numLines")).and_then(Value::as_f64);
        if let (Some(start), Some(lines)) = (start, lines) {
            result.range = Some(LineRange { start, end: start + lines.max(1.0) - 1.0 });
        }
    }
    if failed || file.is_empty() {
        return result;
    }
    let hunks: Vec<PatchHunk> = field("structuredPatch").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    if !hunks.is_empty() {
        result.edit = Some(edit_from_hunks(&file, &hunks));
    } else if let (Some("create"), Some(content)) = (field("type").and_then(Value::as_str), field("content").and_then(Value::as_str)) {
        result.edit = Some(edit_from_strings(&file, "", content));
    } else if let (Some(before), Some(after)) = (args.get("old_string").and_then(Value::as_str), args.get("new_string").and_then(Value::as_str)) {
        result.edit = Some(edit_from_strings(&file, before, after));
    }
    result
}

pub(crate) fn handle_line(ctx: &AdapterContext, stream: &mut Stream, line: &str) {
    let Ok(event) = serde_json::from_str::<Value>(line) else { return };
    let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
    // Claude ends at once, with no session and no turn, when the session to resume ran on another computer.
    if kind == "result"
        && stream.resuming
        && !stream.started
        && autopilot_contracts::js::truthy(event.get("is_error"))
        && event.get("num_turns").and_then(Value::as_f64).unwrap_or(0.0) == 0.0
    {
        stream.resume_missing = true;
        return;
    }
    match kind {
        "system" if event.get("subtype").and_then(Value::as_str) == Some("init") => {
            stream.started = true;
            let session = str_of(event.get("session_id"));
            if !session.is_empty() {
                ctx.emit("session.started", json!({ "sessionId": session, "resumable": true, "resumed": stream.resuming }));
            }
            let mode = event.get("permissionMode").and_then(Value::as_str).unwrap_or(&stream.permission_mode).to_owned();
            ctx.progress(format!("Claude session {} · {mode}", session.chars().take(8).collect::<String>()));
            if let Some(report) = ctx.mcp.as_ref().and_then(|mcp| event.get("mcp_servers").and_then(|listed| mcp.claude_report(listed))) {
                ctx.emit("run.progress", report);
            }
        }
        "assistant" => {
            // Claude Code writes its own notices as synthetic assistant turns repeating the result's error; report it once.
            if event.pointer("/message/model").and_then(Value::as_str) == Some(SYNTHETIC_MODEL) {
                return;
            }
            for block in event.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                let block_type = block.get("type").and_then(Value::as_str).unwrap_or_default();
                let thinking = str_of(block.get("thinking").filter(|v| !v.is_null()).or(block.get("text")));
                if matches!(block_type, "thinking" | "reasoning") && !thinking.trim().is_empty() {
                    ctx.emit("agent.thinking", json!({ "text": thinking }));
                } else if block_type == "text" && !str_of(block.get("text")).trim().is_empty() {
                    stream.last_text = str_of(block.get("text"));
                    ctx.emit("agent.message", json!({ "text": stream.last_text }));
                } else if block_type == "tool_use" {
                    let call = ToolCallRef {
                        call_id: block.get("id").filter(|v| autopilot_contracts::js::truthy(Some(v))).map(|v| str_of(Some(v))),
                        name: Some(block.get("name").and_then(Value::as_str).unwrap_or("tool").to_owned()),
                        args: block.get("input").cloned(),
                    };
                    stream.tools.started(ctx, call, event_time(&event));
                }
            }
        }
        "user" => {
            let content = event.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
            let results: Vec<&Value> = content.iter().filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result")).collect();
            let structured = (results.len() == 1).then(|| event.get("tool_use_result").filter(|v| !v.is_null()).or(event.get("toolUseResult"))).flatten();
            for block in results {
                let call_id = block.get("tool_use_id").filter(|v| autopilot_contracts::js::truthy(Some(v))).map(|v| str_of(Some(v)));
                let result = tool_result(stream.tools.pending(call_id.as_deref()), block, structured, &ctx.worktree);
                stream.tools.completed(ctx, ToolCallRef { call_id, ..Default::default() }, result, event_time(&event));
            }
        }
        "result" => {
            let subtype = event.get("subtype").and_then(Value::as_str);
            if autopilot_contracts::js::truthy(event.get("is_error")) || subtype.is_some_and(|s| !s.is_empty() && s != "success") {
                let reason = ["result", "error", "subtype"].iter().find_map(|key| event.get(*key).filter(|v| !v.is_null()));
                stream.last_error = reason.map(|value| str_of(Some(value))).unwrap_or_else(|| "run failed".into());
            } else if let Some(result) = event.get("result").and_then(Value::as_str).filter(|text| !text.trim().is_empty()) {
                stream.last_text = result.to_owned();
            }
        }
        "error" => {
            let message = event.pointer("/error/message").or(event.get("message")).filter(|v| !v.is_null());
            stream.last_error = message.map(|value| str_of(Some(value))).unwrap_or_else(|| "unknown error".into());
        }
        _ => {}
    }
}

#[cfg(test)]
mod session_tests {
    use autopilot_worker_kit::testing::context_with_own_home;

    use super::*;

    #[tokio::test]
    async fn a_moved_conversation_is_found_under_the_new_checkout_with_its_folder() {
        let (there, here) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let [old, new] = [&there, &here].map(|dir| context_with_own_home(dir.path(), "claude", "CLAUDE_CONFIG_DIR"));
        let left = projects_dir(&old).await.unwrap().join("-old-checkout");
        std::fs::create_dir_all(left.join("s-1/subagents")).unwrap();
        std::fs::write(left.join("s-1.jsonl"), "talk").unwrap();
        std::fs::write(left.join("s-1/subagents/a.jsonl"), "aside").unwrap();
        std::fs::write(left.join("s-2.jsonl"), "other").unwrap();

        let files = export_session(&old, "s-1").await.unwrap();
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(import_session(&new, "s-1", &files).await.unwrap());
        assert_eq!(export_session(&new, "s-1").await.unwrap(), files);
        assert!(export_session(&new, "s-2").await.unwrap().is_empty());
        assert!(!import_session(&new, "s-3", &files).await.unwrap(), "another conversation's files are not this one's");
    }
}

#[cfg(test)]
mod stream_tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use autopilot_worker_kit::testing::{context_with, Recorded};
    use autopilot_worker_kit::tool_calls::ToolCalls;
    use serde_json::{json, Map, Value};

    use super::{handle_line, Stream};

    struct Replay {
        sink: Arc<Recorded>,
        ctx: autopilot_worker_kit::AdapterContext,
        stream: Stream,
        clock: Arc<AtomicU64>,
    }

    fn replay() -> Replay {
        let sink = Arc::new(Recorded::default());
        let ctx = context_with(std::path::Path::new("/repo"), sink.clone());
        let clock = Arc::new(AtomicU64::new(0));
        let reader = clock.clone();
        let stream = Stream::new("acceptEdits", false, ToolCalls::with_clock(Box::new(move || reader.load(Ordering::SeqCst) as f64)));
        Replay { sink, ctx, stream, clock }
    }

    impl Replay {
        fn feed(&mut self, events: &[Value]) {
            for event in events {
                handle_line(&self.ctx, &mut self.stream, &event.to_string());
            }
        }
        fn calls(&self) -> Vec<Map<String, Value>> {
            self.sink.events.lock().unwrap().iter().filter(|(kind, _)| kind == "tool.call").map(|(_, payload)| payload.clone()).collect()
        }
        fn completed(&self) -> Vec<Map<String, Value>> {
            self.calls().into_iter().filter(|call| call["phase"] == "completed").collect()
        }
    }

    fn tool_use(id: &str, name: &str, input: Value) -> Value {
        json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": id, "name": name, "input": input }] } })
    }

    fn tool_result(id: &str, content: Value, extra: Value, is_error: bool) -> Value {
        let mut event = json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error }] } });
        if let Value::Object(extra) = extra {
            event.as_object_mut().unwrap().extend(extra);
        }
        event
    }

    fn missing_session() -> Value {
        json!({ "type": "result", "subtype": "error_during_execution", "is_error": true, "num_turns": 0 })
    }

    #[test]
    fn a_session_not_on_this_computer_is_reported_for_a_fresh_start() {
        let mut replay = replay();
        replay.stream = Stream::new("acceptEdits", true, ToolCalls::new());
        replay.feed(&[missing_session()]);
        assert!(replay.stream.resume_missing);
        assert_eq!(replay.stream.last_error, "");
        assert!(replay.sink.events.lock().unwrap().is_empty());
    }

    #[test]
    fn the_same_failure_is_the_runs_error_without_a_resume_or_after_it_started() {
        let mut cold = replay();
        cold.feed(&[missing_session()]);
        assert!(!cold.stream.resume_missing);
        assert_eq!(cold.stream.last_error, "error_during_execution");
        let mut resumed = replay();
        resumed.stream = Stream::new("acceptEdits", true, ToolCalls::new());
        let mut late = missing_session();
        late["num_turns"] = json!(3);
        resumed.feed(&[json!({ "type": "system", "subtype": "init", "session_id": "sess_here" }), late]);
        assert!(!resumed.stream.resume_missing);
        assert_eq!(resumed.stream.last_error, "error_during_execution");
    }

    #[test]
    fn a_usage_limit_is_the_runs_error_and_not_also_an_agent_message() {
        let notice = "Claude AI usage limit reached|1763740800";
        let mut replay = replay();
        replay.feed(&[
            json!({ "type": "system", "subtype": "init", "session_id": "sess_limit" }),
            json!({ "type": "assistant", "message": { "model": "<synthetic>", "content": [{ "type": "text", "text": notice }] } }),
            json!({ "type": "result", "subtype": "success", "is_error": true, "result": notice, "num_turns": 1 }),
        ]);
        assert_eq!(replay.stream.last_error, notice);
        assert_eq!(replay.stream.last_text, "");
        let messages = replay.sink.events.lock().unwrap().iter().filter(|(kind, _)| kind == "agent.message").count();
        assert_eq!(messages, 0, "the pause that follows is the one message");
    }

    #[test]
    fn the_agents_own_text_is_still_a_message() {
        let mut replay = replay();
        replay.feed(&[json!({ "type": "assistant", "message": { "model": "claude-opus", "content": [{ "type": "text", "text": "Done." }] } })]);
        assert_eq!(replay.stream.last_text, "Done.");
        assert_eq!(replay.sink.events.lock().unwrap().iter().filter(|(kind, _)| kind == "agent.message").count(), 1);
    }

    #[test]
    fn a_bash_call_is_paired_with_its_result() {
        let mut replay = replay();
        replay.feed(&[tool_use("toolu_1", "Bash", json!({ "command": "rg widgets" }))]);
        replay.clock.store(8_000, Ordering::SeqCst);
        replay.feed(&[tool_result("toolu_1", json!("activity.rs\ncomposer.rs"), json!({ "tool_use_result": { "stdout": "x" } }), false)]);
        let calls = replay.calls();
        assert_eq!(Value::Object(calls[0].clone()), json!({ "name": "Bash", "args": { "command": "rg widgets" }, "ok": true, "output": "", "callId": "toolu_1", "phase": "started" }));
        assert_eq!(
            Value::Object(calls[1].clone()),
            json!({ "name": "Bash", "args": {}, "ok": true, "output": "activity.rs\ncomposer.rs", "phase": "completed", "callId": "toolu_1", "durationMs": 8000, "exitCode": 0 })
        );
        assert_eq!(replay.stream.tools.count, 1);
    }

    #[test]
    fn a_failed_bash_call_keeps_its_exit_code_and_a_background_one_has_none() {
        let mut replay = replay();
        replay.feed(&[
            tool_use("toolu_1", "Bash", json!({ "command": "pnpm test" })),
            tool_result("toolu_1", json!("Exit code 2\n1 failing"), json!({}), true),
            tool_use("toolu_2", "Bash", json!({ "command": "pnpm dev", "run_in_background": true })),
            tool_result("toolu_2", json!("Command running in background"), json!({}), false),
        ]);
        let completed = replay.completed();
        assert_eq!((completed[0]["ok"].clone(), completed[0]["exitCode"].clone()), (json!(false), json!(2)));
        assert!(!completed[1].contains_key("exitCode"));
    }

    #[test]
    fn a_read_records_the_lines_it_returned() {
        let mut replay = replay();
        replay.feed(&[
            tool_use("toolu_1", "Read", json!({ "file_path": "/repo/activity.rs", "offset": 84, "limit": 8 })),
            tool_result(
                "toolu_1",
                json!([{ "type": "text", "text": "    84→fn a() {\n    85→}" }]),
                json!({ "tool_use_result": { "type": "text", "file": { "filePath": "/repo/activity.rs", "numLines": 8, "startLine": 84 } } }),
                false,
            ),
            tool_use("toolu_2", "Read", json!({ "file_path": "/repo/composer.rs" })),
            tool_result("toolu_2", json!("     1→use gpui;\n     2→\n     3→fn main() {}"), json!({}), false),
        ]);
        let completed = replay.completed();
        assert_eq!(completed[0]["range"], json!({ "start": 84, "end": 91 }));
        assert_eq!(completed[0]["output"], json!("    84→fn a() {\n    85→}"));
        assert_eq!(completed[1]["range"], json!({ "start": 1, "end": 3 }));
    }

    #[test]
    fn an_edit_or_write_records_its_diff() {
        let mut replay = replay();
        replay.feed(&[
            tool_use("toolu_1", "Write", json!({ "file_path": "/repo/preview.html", "content": "<p>" })),
            tool_result(
                "toolu_1",
                json!("The file was updated"),
                json!({ "tool_use_result": { "type": "update", "filePath": "/repo/preview.html", "structuredPatch": [{ "oldStart": 1, "oldLines": 2, "newStart": 1, "newLines": 3, "lines": [" <p>", "-old", "+new", "+more"] }] } }),
                false,
            ),
            tool_use("toolu_2", "Edit", json!({ "file_path": "/repo/a.ts", "old_string": "const a = 1;", "new_string": "const a = 2;" })),
            tool_result("toolu_2", json!("The file was updated"), json!({}), false),
            tool_use("toolu_3", "Write", json!({ "file_path": "/repo/new.ts", "content": "a\nb" })),
            tool_result("toolu_3", json!("File created"), json!({ "tool_use_result": { "type": "create", "filePath": "/repo/new.ts", "content": "a\nb", "structuredPatch": [] } }), false),
            tool_use("toolu_4", "Edit", json!({ "file_path": "/repo/a.ts", "old_string": "x", "new_string": "y" })),
            tool_result("toolu_4", json!("String to replace not found"), json!({}), true),
        ]);
        let completed = replay.completed();
        assert_eq!(
            completed[0]["edit"],
            json!({ "path": "preview.html", "additions": 2, "deletions": 1, "diff": "--- a/preview.html\n+++ b/preview.html\n@@ -1,2 +1,3 @@\n <p>\n-old\n+new\n+more" })
        );
        assert_eq!((completed[1]["edit"]["additions"].clone(), completed[1]["edit"]["deletions"].clone()), (json!(1), json!(1)));
        assert_eq!(completed[2]["edit"]["path"], json!("new.ts"));
        assert_eq!(completed[2]["edit"]["additions"], json!(2));
        assert!(!completed[3].contains_key("edit"), "a failed edit changed nothing");
    }

    #[test]
    fn an_unmatched_result_is_recorded_and_timestamps_set_the_duration() {
        let mut replay = replay();
        let mut started = tool_use("toolu_1", "Grep", json!({ "pattern": "x" }));
        started["timestamp"] = json!("2026-11-17T10:00:00.000Z");
        let mut finished = tool_result("toolu_1", json!("3 matches"), json!({}), false);
        finished["timestamp"] = json!("2026-11-17T10:00:02.500Z");
        replay.feed(&[tool_result("toolu_gone", json!("late"), json!({}), false), started, finished]);
        let calls = replay.calls();
        assert_eq!(Value::Object(calls[0].clone()), json!({ "name": "tool", "args": {}, "ok": true, "output": "late", "phase": "completed", "callId": "toolu_gone" }));
        assert_eq!(calls[2]["durationMs"], json!(2500));
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use autopilot_contracts::project_mcps::ProjectMcpTransport;
    use autopilot_worker_kit::mcp::{RunMcp, RunMcpServer};
    use autopilot_worker_kit::testing::{context_with, Recorded};
    use serde_json::json;

    #[tokio::test]
    #[ignore]
    async fn a_live_run_commits_what_claude_wrote() {
        let dir = std::env::temp_dir().join(format!("autopilot-claude-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for args in [&["init", "-q"][..], &["commit", "-q", "--allow-empty", "-m", "start"]] {
            autopilot_worker_kit::git::git(&dir, args).await.unwrap();
        }
        let sink = Arc::new(Recorded::default());
        let mut ctx = context_with(&dir, sink.clone());
        ctx.model = "claude/haiku".into();
        ctx.prompt.task = "Create a file HELLO.md containing exactly the word hello. Do nothing else.".into();
        ctx.task.title = "Add HELLO.md".into();
        let result = super::run(&ctx).await.unwrap();
        assert!(result.summary.contains("commit"), "{}", result.summary);
        assert_eq!(std::fs::read_to_string(dir.join("HELLO.md")).unwrap().trim(), "hello");
        let kinds: Vec<String> = sink.events.lock().unwrap().iter().map(|(kind, _)| kind.clone()).collect();
        assert!(kinds.iter().any(|k| k == "session.started") && kinds.iter().any(|k| k == "git.commit"), "{kinds:?}");
        assert!(!sink.usage.lock().unwrap().is_empty(), "usage is sniffed from the stream");
        let _ = std::fs::remove_dir_all(&dir);
    }

    const PROBE_SERVER: &str = r#"
const rl = require("readline").createInterface({ input: process.stdin });
const send = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\n");
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  if (msg.method === "initialize") send(msg.id, { protocolVersion: msg.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "probe", version: "1.0.0" } });
  else if (msg.method === "tools/list") send(msg.id, { tools: [{ name: "ping", description: "Answers pong", inputSchema: { type: "object", properties: {} } }] });
  else if (msg.method === "tools/call") send(msg.id, { content: [{ type: "text", text: "pong" }] });
  else send(msg.id, {});
});
"#;

    fn granted_probe(command: &str, args: Vec<String>, env: Vec<(String, String)>) -> RunMcp {
        RunMcp {
            servers: vec![RunMcpServer {
                id: "pmcp_probe".into(),
                key: "probe".into(),
                name: "Probe".into(),
                transport: ProjectMcpTransport::Stdio,
                command: Some(command.into()),
                args,
                url: None,
                env,
            }],
            ..Default::default()
        }
    }

    async fn repository(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autopilot-claude-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for args in [&["init", "-q"][..], &["commit", "-q", "--allow-empty", "-m", "start"]] {
            autopilot_worker_kit::git::git(&dir, args).await.unwrap();
        }
        dir
    }

    #[tokio::test]
    #[ignore]
    async fn a_live_run_sees_the_granted_mcp_servers_tools() {
        let dir = repository("mcp-live").await;
        let server = dir.with_extension("probe.js");
        std::fs::write(&server, PROBE_SERVER).unwrap();
        let sink = Arc::new(Recorded::default());
        let mut ctx = context_with(&dir, sink.clone());
        ctx.model = "claude/haiku".into();
        ctx.mcp = Some(granted_probe("node", vec![server.display().to_string()], Vec::new()));
        ctx.prompt.task = "List the full name of every tool you have whose name starts with mcp__, one per line, and nothing else. If there are none, reply NONE.".into();
        let outcome = super::run(&ctx).await;
        let _ = std::fs::remove_file(&server);
        let _ = std::fs::remove_dir_all(&dir);
        outcome.unwrap();
        let events = sink.events.lock().unwrap();
        let said: Vec<&str> = events.iter().filter(|(kind, _)| kind == "agent.message").filter_map(|(_, payload)| payload["text"].as_str()).collect();
        assert!(said.iter().any(|text| text.contains("mcp__probe__ping")), "the agent does not see the granted server's tool: {said:?}");
        let reported = events.iter().find(|(kind, payload)| kind == "run.progress" && payload.contains_key("mcp"));
        assert_eq!(reported.map(|(_, payload)| payload["mcp"].clone()), Some(json!([{ "id": "pmcp_probe", "error": null }])));
    }

    #[cfg(unix)]
    const STAND_IN: &str = r#"#!/bin/sh
here=$(dirname "$0")
printf '%s\n' "$@" > "$here/argv"
config=""
previous=""
for arg in "$@"; do
  [ "$previous" = "--mcp-config" ] && config="$arg"
  previous="$arg"
done
servers='[]'
if [ -n "$config" ]; then
  cp "$config" "$here/mcp-config.json"
  ls -l "$config" | cut -c1-10 > "$here/mcp-config.mode"
  grep -q '"probe"' "$config" && servers='[{"name":"probe","status":"connected"}]'
fi
echo "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"session-1\",\"mcp_servers\":$servers}"
echo '{"type":"result","subtype":"success","result":"done"}'
"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn the_granted_mcp_servers_are_handed_to_claude() {
        use std::os::unix::fs::PermissionsExt;

        let dir = repository("mcp").await;
        let bin = dir.with_extension("bin");
        let _ = std::fs::remove_dir_all(&bin);
        std::fs::create_dir_all(&bin).unwrap();
        let stand_in = bin.join("claude");
        std::fs::write(&stand_in, STAND_IN).unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("AUTOPILOT_CLAUDE_BIN", &stand_in);
        let sink = Arc::new(Recorded::default());
        let mut ctx = context_with(&dir, sink.clone());
        ctx.mcp = Some(granted_probe("npx", vec!["probe-server".into()], vec![("PROBE_TOKEN".into(), "probe-secret".into())]));
        let outcome = super::run(&ctx).await;
        std::env::remove_var("AUTOPILOT_CLAUDE_BIN");
        let argv = std::fs::read_to_string(bin.join("argv")).unwrap_or_default();
        let config = std::fs::read_to_string(bin.join("mcp-config.json")).unwrap_or_default();
        let mode = std::fs::read_to_string(bin.join("mcp-config.mode")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&bin);
        let _ = std::fs::remove_dir_all(&dir);
        outcome.unwrap();
        let argv: Vec<&str> = argv.lines().collect();
        assert!(argv.contains(&"--mcp-config"), "claude was not given the granted servers: {argv:?}");
        assert!(!argv.contains(&"--strict-mcp-config"), "the user's own servers stay: {argv:?}");
        assert!(!argv.iter().any(|arg| arg.contains("probe-secret")), "a credential value is on the command line");
        let config: serde_json::Value = serde_json::from_str(&config).expect("the --mcp-config file is JSON");
        assert_eq!(config["mcpServers"]["probe"]["command"], "npx");
        assert_eq!(config["mcpServers"]["probe"]["env"]["PROBE_TOKEN"], "probe-secret");
        assert_eq!(mode.trim(), "-rw-------", "the config holds credentials and is private to the user");
        let events = sink.events.lock().unwrap();
        let reported = events.iter().find(|(kind, payload)| kind == "run.progress" && payload.contains_key("mcp"));
        assert_eq!(reported.map(|(_, payload)| payload["mcp"].clone()), Some(json!([{ "id": "pmcp_probe", "error": null }])));
    }
}
