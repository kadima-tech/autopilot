//! Codex CLI.
//!
//! Non-interactive shape: `codex exec --json`. Events are item-based:
//! `item.completed` wraps agent messages, file changes, commands and MCP tool
//! calls, so one parser handles every tool kind. `--skip-git-repo-check`
//! matters: Codex's idea of "a repo" is stricter than a fresh worktree.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::credential_broker::BROKER_REFRESH_BUDGET_MS;
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::broker::mint_access_token;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::homes::{isolated_home, link_into, remove_path, Link};
use autopilot_worker_kit::json::str_of;
use autopilot_worker_kit::openshell::openshell_enabled;
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::profile::apply_profile;
use autopilot_worker_kit::run::{cache_home, credential_env, extra_args, fail_message, harness_model, run_harness, setting, subscription_billing, vault_credential, HarnessRun};
use autopilot_worker_kit::sandbox::unconfined_fallback;
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult};
use serde_json::{json, Value};

use crate::app_server::{run_codex_app_server, AppServerEvent, AppServerOptions, Mint};

/// Configuration a sandbox needs. `workspace-write` blocks the network by
/// default, but every tool a run is given reaches the control plane over
/// HTTP; the sandbox still confines writes to the worktree.
pub fn sandbox_config(sandbox: &str) -> Vec<String> {
    if sandbox == "workspace-write" {
        vec!["-c".into(), "sandbox_workspace_write.network_access=true".into()]
    } else {
        Vec::new()
    }
}

pub struct CodexArgs<'a> {
    pub resume_session_id: Option<&'a str>,
    pub worktree: &'a str,
    pub sandbox: &'a str,
    pub model: Option<&'a str>,
    pub images: &'a [String],
    pub extra: &'a [String],
    pub prompt: &'a str,
}

/// The Codex invocation. `codex exec resume` accepts a narrower option set
/// than `codex exec`: no `-C` and no `-s`, so a resumed run expresses the
/// sandbox as configuration and runs in the worktree as its cwd.
pub fn codex_args(options: &CodexArgs<'_>) -> Vec<String> {
    let mut args: Vec<String> = vec!["exec".into()];
    if let Some(session) = options.resume_session_id {
        args.extend(["resume".into(), session.to_owned()]);
    }
    args.extend(["--json".into(), "--skip-git-repo-check".into()]);
    if options.resume_session_id.is_none() {
        args.extend(["-C".into(), options.worktree.to_owned(), "-s".into(), options.sandbox.to_owned()]);
    }
    // Autopilot's approval gate has already decided this run may execute.
    args.extend(["-c".into(), "approval_policy=\"never\"".into()]);
    args.extend(sandbox_config(options.sandbox));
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
    // Codex attaches images natively, which beats asking it to read a path.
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
    // OpenShell is the boundary, so Codex's own sandbox is redundant there.
    let sandbox = match (openshell_enabled(ctx), setting(ctx, "sandbox")) {
        (true, _) => "danger-full-access".to_owned(),
        (false, Some(sandbox)) => sandbox,
        (false, None) if unconfined_fallback(ctx, "codex").await => "danger-full-access".to_owned(),
        (false, None) => "workspace-write".to_owned(),
    };
    let approval = setting(ctx, "approvalPolicy").unwrap_or_else(|| "never".into());
    if approval != "never" {
        ctx.log(&format!("codex: ignoring configured approval policy \"{approval}\"; approvals are decided by Autopilot"));
    }
    let model = harness_model(ctx, "codex");
    // A subscription run is the app-server path, never `codex exec`: exec
    // refreshes ChatGPT auth itself and would become a second refresher.
    let using_broker = subscription_billing(ctx)?;
    let images = ctx.attachment_paths();
    let worktree = ctx.worktree.display().to_string();
    let args = codex_args(&CodexArgs {
        resume_session_id: ctx.resume_session_id.as_deref(),
        worktree: &worktree,
        sandbox: &sandbox,
        model: model.as_deref(),
        images: &images,
        extra: &extra_args(ctx),
        prompt: &prompt,
    });

    // Codex keeps auth in CODEX_HOME, so the per-run home links the real
    // one's credentials. A vault credential supplies OPENAI_API_KEY instead,
    // and a broker run must never see a machine login.
    let using_vault = !using_broker && vault_credential(ctx);
    let ambient = autopilot_worker_kit::env::raw_var("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".codex"));
    let credential_source = match ctx.profile_source().map(PathBuf::from) {
        Some(source) if source.exists() => source,
        _ => ambient,
    };
    let credentials: Vec<Link> = if using_vault || using_broker {
        Vec::new()
    } else if ctx.profile.is_some() {
        vec![Link::file(credential_source.join("auth.json"))]
    } else {
        vec![Link::file(credential_source.join("auth.json")), Link::file(credential_source.join("config.toml"))]
    };
    let (home, _) = isolated_home(ctx, "codex-home", &credentials).await?;
    let profile_env = match ctx.profile.as_ref() {
        Some(profile) => apply_profile(&ctx.worktree, profile, ctx.is_scratch()).await?,
        None => Default::default(),
    };
    let tool_env = agent_tool_env(ctx).await?;
    // A settings-only profile supplies an empty directory; the login still comes from the machine.
    let codex_home = profile_env.get("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.clone());
    let linked = if using_vault || using_broker { Vec::new() } else { link_into(&codex_home, &credentials).await? };
    if !linked.is_empty() {
        ctx.progress(format!("Codex credentials linked: {}", linked.join(", ")));
    }
    if using_vault {
        if let Some(credential) = ctx.credential.as_ref() {
            ctx.progress(format!("Using the profile credential {}; no local Codex auth.json is read.", credential.env_var));
        }
    }
    if using_broker {
        // A machine login would refresh the lineage locally; an ambient API
        // key would silently switch the run to credits.
        remove_path(&codex_home.join("auth.json")).await;
        let label = ctx.billing.as_ref().map(|billing| billing.label.clone()).unwrap_or_default();
        ctx.progress(format!("Billing: {label}. Codex runs through the app-server chatgptAuthTokens mode; no local auth.json is read."));
    }

    let mut env = merged(merged(merged(process_env(), profile_env), tool_env), if using_broker { Default::default() } else { credential_env(ctx) });
    env.insert("CODEX_HOME".into(), codex_home.display().to_string());
    env.insert("XDG_CACHE_HOME".into(), cache_home(&home));
    env.insert("NO_COLOR".into(), "1".into());
    if using_broker {
        for key in ["OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"] {
            env.remove(key);
        }
        return run_subscription(ctx, binary, env, &sandbox, model, prompt, images, &codex_home).await;
    }

    ctx.step(format!("Starting Codex (sandbox: {sandbox})"), 1, 3);
    let mut stream = Stream::default();
    let mut on_line = |line: &str| handle_line(ctx, &mut stream, line);
    let result = run_harness(
        ctx,
        HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    if result.code != 0 {
        anyhow::bail!(fail_message(&result, "codex", &stream.last_error));
    }
    finalize_run(ctx, &stream.last_text, stream.tool_calls, "Codex finished without file changes.").await
}

#[allow(clippy::too_many_arguments)]
async fn run_subscription(
    ctx: &AdapterContext,
    binary: String,
    env: autopilot_worker_kit::Env,
    sandbox: &str,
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
    let on_event = |event: AppServerEvent| match event {
        AppServerEvent::Message(text) if !text.is_empty() => ctx.emit("agent.message", json!({ "text": text })),
        AppServerEvent::Thinking(text) if !text.is_empty() => ctx.emit("agent.thinking", json!({ "text": text })),
        AppServerEvent::Tool { name, args, ok, output } => {
            ctx.emit("tool.call", json!({ "name": name, "args": args, "ok": ok, "output": output }))
        }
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
    // The app-server may persist the short-lived host token in its home; a
    // worker should not leave even that behind.
    remove_path(&codex_home.join("auth.json")).await;
    let result = result?;
    if let Some(session) = result.session_id.as_ref() {
        ctx.emit("session.started", json!({ "sessionId": session, "resumable": true, "resumed": ctx.resume_session_id.is_some() }));
    }
    finalize_run(ctx, &result.last_text, result.tool_calls, "Codex finished without file changes.").await
}

#[derive(Default)]
struct Stream {
    last_text: String,
    last_error: String,
    last_thinking: String,
    tool_calls: usize,
}

fn handle_line(ctx: &AdapterContext, stream: &mut Stream, line: &str) {
    let Ok(event) = serde_json::from_str::<Value>(line) else { return };
    let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
    match kind {
        "thread.started" => {
            let session = str_of(event.get("thread_id"));
            if !session.is_empty() {
                ctx.emit("session.started", json!({ "sessionId": session, "resumable": true, "resumed": ctx.resume_session_id.is_some() }));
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
        // Reasoning is scratchpad context, not the answer.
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
    if kind != "item.completed" {
        return;
    }
    match item_type {
        "command_execution" | "mcp_tool_call" | "web_search" => {
            stream.tool_calls += 1;
            let name = if item_type == "command_execution" { "shell".to_owned() } else { item.get("tool").map(|t| str_of(Some(t))).unwrap_or_else(|| item_type.to_owned()) };
            let args = item.get("arguments").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!({ "command": str_of(item.get("command")) }));
            let ok = item.get("status").and_then(Value::as_str) != Some("failed") && item.get("exit_code") != Some(&json!(1));
            let output = item.get("aggregated_output").filter(|v| !v.is_null()).or(item.get("output"));
            ctx.emit(
                "tool.call",
                json!({ "name": name, "args": args, "ok": ok, "output": autopilot_contracts::js::truncate(&str_of(output), 2000) }),
            );
        }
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
        CodexArgs { resume_session_id: resume, worktree: "/tmp/worktree", sandbox, model: None, images: &[], extra: &[], prompt: "do the thing" }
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
        for args in [codex_args(&base(None, "workspace-write")), codex_args(&base(Some("t"), "workspace-write")), crate::app_server::app_server_args("workspace-write")] {
            let index = args.iter().position(|arg| arg == NETWORK).unwrap();
            assert_eq!(args[index - 1], "-c");
        }
        for sandbox in ["read-only", "danger-full-access"] {
            assert!(!codex_args(&base(None, sandbox)).contains(&NETWORK.to_owned()));
            assert_eq!(crate::app_server::app_server_args(sandbox), ["app-server", "--listen", "stdio://"]);
        }
    }
}
