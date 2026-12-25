//! `--skip-git-repo-check` matters: Codex's idea of "a repo" is stricter than a fresh worktree.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::credential_broker::BROKER_REFRESH_BUDGET_MS;
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::broker::mint_access_token;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::{finalize_run, writable_git_dirs};
use autopilot_worker_kit::homes::{harness_home, link_into, remove_path, Link};
use autopilot_worker_kit::autopilot_mcp::{self, toml_servers, Servers};
use autopilot_worker_kit::json::str_of;
use autopilot_worker_kit::mcp::RunMcp;
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::profile::apply_profile;
use autopilot_worker_kit::run::{credential_env, extra_args, harness_exit, harness_model, run_harness, setting, subscription_billing, vault_credential, HarnessRun};
use autopilot_worker_kit::sandbox::sandbox_mode;
use autopilot_worker_kit::sessions::{read_below, report_session, write_below, SessionFile};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult, Env};
use serde_json::{json, Value};

use autopilot_worker_kit::tool_calls::{ToolCallRef, ToolCallResult, ToolCalls};
use autopilot_worker_kit::tools::TOOLCHAIN_HOME_ENV;

use crate::app_server::{codex_tool_item, run_codex_app_server, AppServerEvent, AppServerOptions, CodexToolItem, Mint};

const SIGN_IN_FILE: &str = "auth.json";

/// `workspace-write` blocks the network by default, but every run tool reaches the control plane over HTTP.
pub fn sandbox_config(sandbox: &str, writable_roots: &[String]) -> Vec<String> {
    if sandbox != "workspace-write" {
        return Vec::new();
    }
    let mut config = vec!["-c".into(), "sandbox_workspace_write.network_access=true".into()];
    if !writable_roots.is_empty() {
        config.extend(["-c".into(), format!("sandbox_workspace_write.writable_roots={}", serde_json::to_string(writable_roots).unwrap_or_default())]);
    }
    config
}

pub fn writable_roots_for(env: &autopilot_worker_kit::Env, git_dirs: &[PathBuf]) -> Vec<String> {
    let mut roots: Vec<String> = env.get(TOOLCHAIN_HOME_ENV).cloned().into_iter().collect();
    for dir in git_dirs.iter().map(|dir| dir.display().to_string()) {
        if !roots.contains(&dir) {
            roots.push(dir);
        }
    }
    roots
}

pub struct CodexArgs<'a> {
    pub resume_session_id: Option<&'a str>,
    pub worktree: &'a str,
    pub sandbox: &'a str,
    pub writable_roots: &'a [String],
    pub model: Option<&'a str>,
    pub images: &'a [String],
    pub extra: &'a [String],
    pub prompt: &'a str,
}

/// `codex exec resume` takes no `-C` and no `-s`, so a resumed run sets the sandbox as configuration.
pub fn codex_args(options: &CodexArgs<'_>) -> Vec<String> {
    let mut args: Vec<String> = vec!["exec".into()];
    if let Some(session) = options.resume_session_id {
        args.extend(["resume".into(), session.to_owned()]);
    }
    args.extend(["--json".into(), "--skip-git-repo-check".into()]);
    if options.resume_session_id.is_none() {
        args.extend(["-C".into(), options.worktree.to_owned(), "-s".into(), options.sandbox.to_owned()]);
    }
    args.extend(["-c".into(), "approval_policy=\"never\"".into()]);
    args.extend(sandbox_config(options.sandbox, options.writable_roots));
    if options.resume_session_id.is_some() {
        if options.sandbox == "danger-full-access" {
            args.push("--dangerously-bypass-approvals-and-sandbox".into());
        } else {
            args.extend(["-c".into(), format!("sandbox_mode=\"{}\"", options.sandbox)]);
        }
    }
    if let Some(model) = options.model {
        args.extend(["-m".into(), model.to_owned()]);
    }
    for image in options.images {
        args.extend(["--image".into(), image.clone()]);
    }
    args.extend(options.extra.iter().cloned());
    args.push(options.prompt.to_owned());
    args
}

pub async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("codex", "codex");
    let prompt = ctx.prompt.combined.clone();
    let sandbox = sandbox_mode(ctx, "codex", setting(ctx, "sandbox")).await.unwrap_or_else(|| "workspace-write".to_owned());
    let approval = setting(ctx, "approvalPolicy").unwrap_or_else(|| "never".into());
    if approval != "never" {
        ctx.log(&format!("codex: ignoring configured approval policy \"{approval}\"; approvals are decided by Autopilot"));
    }
    let model = harness_model(ctx, "codex");
    // `codex exec` refreshes ChatGPT auth itself and would become a second refresher.
    let using_broker = subscription_billing(ctx)?;
    let images = ctx.attachment_paths();
    let worktree = ctx.worktree.display().to_string();

    let using_vault = !using_broker && vault_credential(ctx);
    let profile_env = apply_profile(ctx).await?;
    let tool_env = agent_tool_env(ctx).await?;
    let writable_roots = writable_roots_for(&tool_env, &writable_git_dirs(&ctx.worktree).await);
    let (codex_home, linked) = codex_home(ctx, &profile_env).await?;
    let mcp = run_mcp(ctx, &tool_env, &own_mcp_servers(&codex_home).unwrap_or_default());
    let mcp_config = mcp.codex_args();
    if let Some(mcp) = ctx.mcp.as_ref() {
        ctx.progress(mcp.summary());
    }
    let extra = [mcp_config.clone(), extra_args(ctx)].concat();
    let args = codex_args(&CodexArgs {
        resume_session_id: ctx.resume_session_id.as_deref(),
        worktree: &worktree,
        sandbox: &sandbox,
        writable_roots: &writable_roots,
        model: model.as_deref(),
        images: &images,
        extra: &extra,
        prompt: &prompt,
    });
    if !linked.is_empty() {
        ctx.progress(format!("Codex credentials linked: {}", linked.join(", ")));
    }
    if using_vault {
        if let Some(credential) = ctx.credential.as_ref() {
            ctx.progress(format!("Using the profile credential {}; no local Codex auth.json is read.", credential.env_var));
        }
    }
    if using_broker {
        remove_path(&codex_home.join(SIGN_IN_FILE)).await;
        let label = ctx.billing.as_ref().map(|billing| billing.label.clone()).unwrap_or_default();
        ctx.progress(format!("Billing: {label}. Codex runs through the app-server chatgptAuthTokens mode; no local auth.json is read."));
    }

    let mut env = merged(merged(merged(process_env(), profile_env), tool_env), if using_broker { Default::default() } else { credential_env(ctx, "codex") });
    env.extend(mcp.codex_env());
    env.insert("CODEX_HOME".into(), codex_home.display().to_string());
    env.insert("NO_COLOR".into(), "1".into());
    if using_broker {
        for key in ["OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"] {
            env.remove(key);
        }
        return run_subscription(ctx, binary, env, &sandbox, writable_roots, mcp_config, model, prompt, images, &codex_home).await;
    }

    ctx.step(format!("Starting Codex (sandbox: {sandbox})"), 1, 3);
    let mut stream = Stream::new(ToolCalls::new());
    let mut on_line = |line: &str| handle_line(ctx, &mut stream, line);
    let result = run_harness(
        ctx,
        HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    if result.code != 0 {
        return Err(harness_exit(&result, "codex", &stream.last_error));
    }
    finalize_run(ctx, &stream.last_text, stream.tools.count, "Codex finished without file changes.").await
}

pub(crate) fn own_mcp_servers(home: &Path) -> anyhow::Result<Servers> {
    toml_servers(&home.join("config.toml"))
}

/// Codex merges an override into the user's entry and refuses one with both a command and an address, so theirs stays when it has an address.
fn run_mcp(ctx: &AdapterContext, tool_env: &Env, own: &Servers) -> RunMcp {
    let mut mcp = RunMcp::of_run(ctx.mcp.as_ref(), tool_env, own);
    if autopilot_mcp::own(own).is_some_and(|own| own.http) {
        mcp.autopilot = None;
    }
    mcp
}

pub(crate) fn ambient_home() -> PathBuf {
    autopilot_worker_kit::env::raw_var("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".codex"))
}

/// The home the run works in, and the sign-in files that were linked into it.
async fn codex_home(ctx: &AdapterContext, profile_env: &Env) -> anyhow::Result<(PathBuf, Vec<String>)> {
    let own_sign_in = subscription_billing(ctx)? || vault_credential(ctx);
    let credential_source = match ctx.profile_source().map(PathBuf::from) {
        Some(source) if source.exists() => source,
        _ => ambient_home(),
    };
    let Some(home) = profile_env.get("CODEX_HOME").map(PathBuf::from) else {
        return Ok((harness_home(ctx, "codex-home", &credential_source, &[SIGN_IN_FILE], own_sign_in).await?, Vec::new()));
    };
    let credentials = if own_sign_in { Vec::new() } else { vec![Link::file(credential_source.join(SIGN_IN_FILE))] };
    let linked = link_into(&home, &credentials).await?;
    Ok((home, linked))
}

async fn sessions_dir(ctx: &AdapterContext) -> anyhow::Result<PathBuf> {
    Ok(codex_home(ctx, &apply_profile(ctx).await?).await?.0.join("sessions"))
}

/// Codex files a conversation as `YYYY/MM/DD/rollout-<time>-<id>.jsonl`.
fn rollout(dir: &Path, relative: &Path, ending: &str) -> Option<PathBuf> {
    let mut below: Vec<_> = std::fs::read_dir(dir.join(relative)).ok()?.flatten().map(|entry| relative.join(entry.file_name())).collect();
    below.sort();
    below.into_iter().rev().find_map(|path| if path.to_string_lossy().ends_with(ending) { Some(path) } else { rollout(dir, &path, ending) })
}

pub(crate) async fn export_session(ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
    let dir = sessions_dir(ctx).await?;
    Ok(match rollout(&dir, Path::new(""), &format!("-{session_id}.jsonl")) {
        Some(file) => read_below(&dir, &file)?,
        None => Vec::new(),
    })
}

/// Codex works in the folder its rollout names, so every mention of the old checkout becomes the new one.
pub(crate) async fn import_session(ctx: &AdapterContext, session_id: &str, from: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
    if from.is_empty() || !files.iter().any(|file| file.path.ends_with(&format!("-{session_id}.jsonl"))) {
        return Ok(false);
    }
    let quoted = |path: &str| serde_json::to_string(path).map(|text| text.trim_matches('"').to_owned());
    let (old, new) = (quoted(from)?, quoted(&ctx.worktree.display().to_string())?);
    let moved: Vec<SessionFile> =
        files.iter().map(|file| SessionFile { path: file.path.clone(), bytes: String::from_utf8_lossy(&file.bytes).replace(&old, &new).into_bytes() }).collect();
    write_below(&sessions_dir(ctx).await?, &moved)?;
    Ok(true)
}

fn report_tool(ctx: &AdapterContext, tools: &mut ToolCalls, tool: CodexToolItem, started: bool) {
    let call = ToolCallRef { call_id: tool.call_id.clone(), name: Some(tool.name.clone()), args: Some(tool.args.clone()) };
    if started {
        tools.started(ctx, call, None);
    } else {
        let result = ToolCallResult {
            ok: Some(tool.ok),
            output: Some(Value::String(tool.output)),
            exit_code: tool.exit_code,
            duration_ms: tool.duration_ms,
            ..Default::default()
        };
        tools.completed(ctx, call, result, None);
    }
}

#[expect(clippy::too_many_arguments, reason = "each argument is a distinct option of the codex invocation")]
async fn run_subscription(
    ctx: &AdapterContext,
    binary: String,
    env: autopilot_worker_kit::Env,
    sandbox: &str,
    writable_roots: Vec<String>,
    config: Vec<String>,
    model: Option<String>,
    prompt: String,
    images: Vec<String>,
    codex_home: &std::path::Path,
) -> anyhow::Result<AdapterResult> {
    ctx.step(format!("Starting Codex app-server (sandbox: {sandbox})"), 1, 3);
    let control_base = ctx.control_base.clone();
    let capability = ctx.broker.clone().expect("checked above");
    let mint: Mint = Arc::new(move |force| {
        let control_base = control_base.clone();
        let capability = capability.clone();
        Box::pin(async move {
            mint_access_token(control_base.as_deref(), &capability, Some(Duration::from_millis(BROKER_REFRESH_BUDGET_MS)), force).await
        })
    });
    let tools = std::sync::Mutex::new(ToolCalls::new());
    let on_event = |event: AppServerEvent| match event {
        AppServerEvent::Message(text) if !text.is_empty() => ctx.emit("agent.message", json!({ "text": text })),
        AppServerEvent::Thinking(text) if !text.is_empty() => ctx.emit("agent.thinking", json!({ "text": text })),
        AppServerEvent::Tool { tool, started } => report_tool(ctx, &mut tools.lock().unwrap_or_else(|p| p.into_inner()), tool, started),
        AppServerEvent::Progress(text) if !text.is_empty() => ctx.progress(text),
        AppServerEvent::Error(text) if !text.is_empty() => ctx.emit("agent.message", json!({ "text": format!("Error: {text}") })),
        _ => {}
    };
    let options = AppServerOptions {
        binary,
        cwd: ctx.worktree.clone(),
        env,
        model,
        sandbox: sandbox.to_owned(),
        writable_roots,
        config,
        prompt,
        images,
        resume_session_id: ctx.resume_session_id.clone(),
        cancel: ctx.cancel.clone(),
        mint,
        idle: None,
        max: None,
    };
    let log = |line: &str| ctx.log(line);
    let result = run_codex_app_server(options, &on_event, &log).await;
    // The app-server may persist the short-lived host token in its home.
    remove_path(&codex_home.join("auth.json")).await;
    let result = result?;
    if let Some(session) = result.session_id.as_ref() {
        report_session(ctx, session);
    }
    finalize_run(ctx, &result.last_text, result.tool_calls, "Codex finished without file changes.").await
}

pub(crate) struct Stream {
    pub last_text: String,
    pub last_error: String,
    last_thinking: String,
    pub tools: ToolCalls,
}

impl Stream {
    pub(crate) fn new(tools: ToolCalls) -> Self {
        Self { last_text: String::new(), last_error: String::new(), last_thinking: String::new(), tools }
    }
}

pub(crate) fn handle_line(ctx: &AdapterContext, stream: &mut Stream, line: &str) {
    let Ok(event) = serde_json::from_str::<Value>(line) else { return };
    let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
    match kind {
        "thread.started" => {
            let session = str_of(event.get("thread_id"));
            if !session.is_empty() {
                report_session(ctx, &session);
            }
            ctx.progress(format!("Codex thread {}", session.chars().take(8).collect::<String>()));
            return;
        }
        "turn.started" => {
            ctx.progress("Codex turn started");
            return;
        }
        "error" => {
            let message = event.get("message").filter(|v| !v.is_null()).or(event.pointer("/error/message"));
            stream.last_error = message.map(|v| str_of(Some(v))).unwrap_or_else(|| "unknown error".into());
            ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
            return;
        }
        _ => {}
    }
    let Some(item) = event.get("item").filter(|item| !item.is_null()) else { return };
    let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
    if item_type == "reasoning" {
        let text = reasoning_text(item);
        if !text.is_empty() && text != stream.last_thinking {
            stream.last_thinking = text.clone();
            ctx.emit("agent.thinking", json!({ "text": text }));
        }
        return;
    }
    if item_type == "agent_message" && matches!(kind, "item.completed" | "item.updated") {
        let text = str_of(item.get("text"));
        if !text.trim().is_empty() {
            stream.last_text = text;
            ctx.emit("agent.message", json!({ "text": stream.last_text }));
        }
        return;
    }
    if let Some(tool) = codex_tool_item(item).filter(|_| matches!(kind, "item.started" | "item.completed")) {
        report_tool(ctx, &mut stream.tools, tool, kind == "item.started");
        return;
    }
    if kind != "item.completed" {
        return;
    }
    match item_type {
        "file_change" => {
            for change in item.get("changes").and_then(Value::as_array).into_iter().flatten() {
                let kind = change.get("kind").and_then(Value::as_str).unwrap_or("edit");
                ctx.progress(format!("{kind} {}", str_of(change.get("path"))));
            }
            if item.get("status").and_then(Value::as_str) == Some("failed") {
                stream.last_error = "Codex reported a failed file change".into();
            }
        }
        "error" => {
            let message = item.get("message").filter(|v| !v.is_null()).or(item.get("text"));
            stream.last_error = message.map(|v| str_of(Some(v))).unwrap_or_else(|| "unknown error".into());
            ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
        }
        _ => {}
    }
}

/// Codex reasoning items have carried text and summary in different shapes.
fn reasoning_text(item: &Value) -> String {
    let mut parts = Vec::new();
    for key in ["text", "reasoning", "summary"] {
        match item.get(key) {
            Some(Value::String(text)) if !text.trim().is_empty() => parts.push(text.clone()),
            Some(Value::Array(items)) => {
                for part in items {
                    match part {
                        Value::String(text) if !text.trim().is_empty() => parts.push(text.clone()),
                        other => {
                            if let Some(text) = other.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                                parts.push(text.to_owned());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORK: &str = "sandbox_workspace_write.network_access=true";

    fn base<'a>(resume: Option<&'a str>, sandbox: &'a str) -> CodexArgs<'a> {
        CodexArgs { resume_session_id: resume, worktree: "/tmp/worktree", sandbox, writable_roots: &[], model: None, images: &[], extra: &[], prompt: "do the thing" }
    }

    #[test]
    fn autopilots_server_takes_the_place_of_the_users_command_but_not_of_an_address() {
        let home = tempfile::tempdir().unwrap();
        let ctx = autopilot_worker_kit::testing::context(home.path());
        let tool_env = Env::from([(autopilot_worker_kit::tools::RUN_TOOLS_ENV.to_owned(), "/run/bin".to_owned())]);
        let key = |config: &str| {
            std::fs::write(home.path().join("config.toml"), config).unwrap();
            run_mcp(&ctx, &tool_env, &own_mcp_servers(home.path()).unwrap()).autopilot.map(|server| server.key)
        };
        assert_eq!(key("").as_deref(), Some("autopilot"));
        assert_eq!(key("[mcp_servers.platform]\ncommand = \"ap\"\nargs = [\"mcp\"]\n").as_deref(), Some("platform"));
        assert_eq!(key("[mcp_servers.autopilot]\nurl = \"http://127.0.0.1:3001/api/mcp\"\n"), None);
    }

    #[test]
    fn a_fresh_run_passes_worktree_and_sandbox() {
        let args = codex_args(&base(None, "workspace-write"));
        assert_eq!(&args[..2], ["exec", "--json"]);
        assert!(!args.contains(&"resume".to_owned()));
        assert!(args.contains(&"-C".to_owned()) && args.contains(&"/tmp/worktree".to_owned()));
        assert!(args.contains(&"-s".to_owned()));
    }

    #[test]
    fn a_resumed_run_omits_the_flags_resume_rejects() {
        let args = codex_args(&base(Some("thread-123"), "workspace-write"));
        assert_eq!(&args[..3], ["exec", "resume", "thread-123"]);
        assert!(!args.contains(&"-C".to_owned()) && !args.contains(&"-s".to_owned()));
        assert!(args.contains(&"sandbox_mode=\"workspace-write\"".to_owned()));
        let full = codex_args(&base(Some("thread-123"), "danger-full-access"));
        assert!(full.contains(&"--dangerously-bypass-approvals-and-sandbox".to_owned()));
        assert!(!full.iter().any(|arg| arg.contains("sandbox_mode")));
    }

    #[test]
    fn options_land_after_the_subcommand_and_the_prompt_last() {
        let images = vec!["/tmp/shot.png".to_owned()];
        let extra = vec!["--foo".to_owned()];
        let args = codex_args(&CodexArgs { model: Some("gpt-5-codex"), images: &images, extra: &extra, ..base(Some("thread-123"), "workspace-write") });
        let joined = args.join(" ");
        assert!(joined.contains("-m gpt-5-codex") && joined.contains("--image /tmp/shot.png"));
        assert_eq!(args[args.len() - 2], "--foo");
        assert_eq!(args.last().unwrap(), "do the thing");
    }

    #[test]
    fn only_the_workspace_sandbox_gets_network_access() {
        for args in [codex_args(&base(None, "workspace-write")), codex_args(&base(Some("t"), "workspace-write")), crate::app_server::app_server_args("workspace-write", &[], &[])] {
            let index = args.iter().position(|arg| arg == NETWORK).unwrap();
            assert_eq!(args[index - 1], "-c");
        }
        for sandbox in ["read-only", "danger-full-access"] {
            assert!(!codex_args(&base(None, sandbox)).contains(&NETWORK.to_owned()));
            assert_eq!(crate::app_server::app_server_args(sandbox, &[], &[]), ["app-server", "--listen", "stdio://"]);
        }
    }

    #[test]
    fn the_toolchain_home_is_a_writable_root_of_the_workspace_sandbox_only() {
        let roots = vec!["/repo/.git/autopilot/toolchains".to_owned()];
        let config = format!("sandbox_workspace_write.writable_roots={}", serde_json::to_string(&roots).unwrap());
        assert!(codex_args(&CodexArgs { writable_roots: &roots, ..base(None, "workspace-write") }).contains(&config));
        assert!(crate::app_server::app_server_args("workspace-write", &roots, &[]).contains(&config));
        assert!(!codex_args(&CodexArgs { writable_roots: &roots, ..base(None, "danger-full-access") }).contains(&config));
        assert!(!codex_args(&base(None, "workspace-write")).iter().any(|arg| arg.contains("writable_roots")));
    }

    #[test]
    fn the_git_directories_are_writable_roots_so_git_works_on_the_run_s_branch() {
        let env: autopilot_worker_kit::Env = [(TOOLCHAIN_HOME_ENV.to_owned(), "/toolchains".to_owned())].into_iter().collect();
        let git_dirs = [PathBuf::from("/repo.git/worktrees/home"), PathBuf::from("/repo.git/objects"), PathBuf::from("/repo.git/refs"), PathBuf::from("/repo.git/objects")];
        assert_eq!(writable_roots_for(&env, &git_dirs), ["/toolchains", "/repo.git/worktrees/home", "/repo.git/objects", "/repo.git/refs"]);
        assert!(writable_roots_for(&Default::default(), &[]).is_empty(), "a scratch directory has no git directories");
    }
}

#[cfg(test)]
mod session_tests {
    use autopilot_worker_kit::testing::context_with_own_home;

    use super::*;

    #[tokio::test]
    async fn a_moved_conversation_works_in_the_new_checkout() {
        let (there, here) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let [old, new] = [&there, &here].map(|dir| context_with_own_home(dir.path(), "codex", "CODEX_HOME"));
        let from = there.path().display().to_string();
        let day = sessions_dir(&old).await.unwrap().join("2026/12/23");
        std::fs::create_dir_all(&day).unwrap();
        let line = |folder: &str| format!("{}\n", json!({ "type": "session_meta", "payload": { "cwd": folder } }));
        std::fs::write(day.join("rollout-2026-12-23T10-00-00-s-1.jsonl"), line(&from)).unwrap();
        std::fs::write(day.join("rollout-2026-12-23T11-00-00-s-2.jsonl"), "other").unwrap();

        let files = export_session(&old, "s-1").await.unwrap();
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(import_session(&new, "s-1", &from, &files).await.unwrap());
        let moved = export_session(&new, "s-1").await.unwrap();
        assert_eq!(moved[0].path, files[0].path);
        assert_eq!(String::from_utf8_lossy(&moved[0].bytes), line(&here.path().display().to_string()));
        assert!(!import_session(&new, "s-3", &from, &files).await.unwrap(), "another conversation's files are not this one's");
        assert!(!import_session(&new, "s-1", "", &files).await.unwrap(), "without the old folder it would work in the wrong one");
    }
}

#[cfg(test)]
mod stream_tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use autopilot_worker_kit::testing::{context_with, Recorded};
    use autopilot_worker_kit::tool_calls::ToolCalls;
    use serde_json::{json, Value};

    use super::{handle_line, Stream};

    #[test]
    fn exec_commands_pair_by_item_id_and_keep_their_exit_code() {
        let sink = Arc::new(Recorded::default());
        let ctx = context_with(std::path::Path::new("/repo"), sink.clone());
        let clock = Arc::new(AtomicU64::new(0));
        let reader = clock.clone();
        let mut stream = Stream::new(ToolCalls::with_clock(Box::new(move || reader.load(Ordering::SeqCst) as f64)));
        let feed = |stream: &mut Stream, event: Value| handle_line(&ctx, stream, &event.to_string());
        feed(&mut stream, json!({ "type": "item.started", "item": { "id": "item_1", "type": "command_execution", "command": "bash -lc 'pnpm test'", "aggregated_output": "", "exit_code": null, "status": "in_progress" } }));
        clock.store(3_200, Ordering::SeqCst);
        feed(&mut stream, json!({ "type": "item.completed", "item": { "id": "item_1", "type": "command_execution", "command": "bash -lc 'pnpm test'", "aggregated_output": "2 failing\n", "exit_code": 2, "status": "failed" } }));
        feed(&mut stream, json!({ "type": "item.completed", "item": { "id": "item_2", "type": "mcp_tool_call", "server": "docs", "tool": "search", "arguments": { "query": "leases" }, "status": "completed" } }));
        feed(&mut stream, json!({ "type": "item.completed", "item": { "id": "item_3", "type": "command_execution", "command": "true", "aggregated_output": "", "exit_code": 0, "status": "completed" } }));
        let calls: Vec<Value> = sink.events.lock().unwrap().iter().filter(|(k, _)| k == "tool.call").map(|(_, p)| Value::Object(p.clone())).collect();
        assert_eq!(
            calls,
            [
                json!({ "name": "shell", "args": { "command": "bash -lc 'pnpm test'" }, "ok": true, "output": "", "callId": "item_1", "phase": "started" }),
                json!({ "name": "shell", "args": {}, "ok": false, "output": "2 failing\n", "phase": "completed", "callId": "item_1", "durationMs": 3200, "exitCode": 2 }),
                json!({ "name": "search", "args": { "query": "leases" }, "ok": true, "output": "", "phase": "completed", "callId": "item_2" }),
                json!({ "name": "shell", "args": { "command": "true" }, "ok": true, "output": "", "phase": "completed", "callId": "item_3", "exitCode": 0 }),
            ]
        );
        assert_eq!(stream.tools.count, 3);
    }

    #[test]
    fn a_long_output_is_passed_on_whole() {
        let sink = Arc::new(Recorded::default());
        let ctx = context_with(std::path::Path::new("/repo"), sink.clone());
        let mut stream = Stream::new(ToolCalls::new());
        let output = "x".repeat(5_000);
        handle_line(&ctx, &mut stream, &json!({ "type": "item.completed", "item": { "id": "item_1", "type": "command_execution", "command": "cat big", "aggregated_output": output, "exit_code": 0 } }).to_string());
        assert_eq!(sink.events.lock().unwrap()[0].1["output"], json!(output));
    }
}
