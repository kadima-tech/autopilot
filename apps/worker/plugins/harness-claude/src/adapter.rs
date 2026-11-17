//! Claude Code.
//!
//! Non-interactive shape: `claude -p <prompt> --output-format stream-json
//! --verbose`. The stream is chat-shaped: assistant messages carry content
//! blocks, so text and tool calls are two blocks of one message. `--verbose`
//! is required: Claude Code refuses stream-json without it.

use std::path::{Path, PathBuf};

use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::homes::{isolated_home, link_into, Link};
use autopilot_worker_kit::json::str_of;
use autopilot_worker_kit::openshell::openshell_enabled;
use autopilot_worker_kit::profile::apply_profile;
use autopilot_worker_kit::run::{cache_home, credential_env, extra_args, fail_message, harness_model, list_setting, run_harness, setting, vault_credential, HarnessRun};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult};
use serde_json::{json, Value};

use crate::approvals::{base_settings, claude_run_settings};
use crate::credentials::{ambient_config_dir, app_state_file, claude_run_config_env, config_dir};

/// Permission presets that never stop to ask a human.
const NON_INTERACTIVE_PERMISSION_MODES: [&str; 4] = ["acceptEdits", "bypassPermissions", "dontAsk", "plan"];

#[derive(Default)]
struct Stream {
    last_text: String,
    last_error: String,
    tool_calls: usize,
}

pub async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("claude", "claude");
    // Approvals are decided by the control plane before the run starts; a
    // stored interactive preset is ignored rather than stalling the run.
    let configured = setting(ctx, "permissionMode");
    let permission_mode = if openshell_enabled(ctx) {
        "bypassPermissions".to_owned()
    } else {
        configured.filter(|mode| NON_INTERACTIVE_PERMISSION_MODES.contains(&mode.as_str())).unwrap_or_else(|| "acceptEdits".into())
    };
    let model = harness_model(ctx, "claude");
    let allowed = list_setting(ctx, "allowedTools");
    let disallowed = list_setting(ctx, "disallowedTools");

    // Claude takes the rules as a real system prompt, so the task message
    // carries only the task.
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

    // A profile must use the sign-in of the directory it was imported from,
    // not the machine's ambient login. With a vault credential the token is
    // the account and no ambient file is linked.
    let using_vault = vault_credential(ctx);
    let ambient = ambient_config_dir();
    let profile_source = ctx.profile_source().map(|source| config_dir(Path::new(source)));
    let credential_source: PathBuf = match profile_source {
        Some(source) if source.exists() => source,
        _ => ambient,
    };
    let credentials: Vec<Link> = if using_vault {
        Vec::new()
    } else {
        let mut links = vec![Link::file(app_state_file(&credential_source))];
        // A profile's snapshot already carries settings.json.
        if ctx.profile_source().is_none() {
            links.push(Link::file(credential_source.join("settings.json")));
        }
        links
    };
    let (home, _) = isolated_home(ctx, "claude-home", &credentials).await?;
    let profile_env = match ctx.profile.as_ref() {
        Some(profile) => apply_profile(&ctx.worktree, profile, ctx.is_scratch()).await?,
        None => Default::default(),
    };
    let tool_env = agent_tool_env(ctx).await?;
    // Headless Claude denies any command outside its allowlist.
    let settings = if permission_mode == "bypassPermissions" { base_settings() } else { claude_run_settings(ctx) };
    let settings_file = home.join("autopilot-approvals.json");
    tokio::fs::write(&settings_file, settings.to_string()).await?;
    args.extend(["--settings".into(), settings_file.display().to_string()]);
    let config_home = profile_env.get("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home.clone());
    let linked = if using_vault { Vec::new() } else { link_into(&config_home, &credentials).await? };
    if !linked.is_empty() {
        ctx.progress(format!("Claude credentials linked: {}", linked.join(", ")));
    }
    if let Some(credential) = ctx.credential.as_ref() {
        ctx.progress(format!("Using the profile credential {}; no local Claude sign-in is read.", credential.env_var));
    }

    let store = if using_vault { config_home.clone() } else { credential_source };
    let env = merged(
        merged(merged(merged(merged(process_env(), profile_env), tool_env), credential_env(ctx)), claude_run_config_env(&config_home, &store)),
        [
            ("XDG_CACHE_HOME", cache_home(&home)),
            ("NO_COLOR", "1".into()),
            ("CI", "1".into()),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ],
    );

    ctx.step(format!("Starting Claude Code ({})", model.as_deref().unwrap_or("default model")), 1, 3);

    let mut stream = Stream::default();
    let mut on_line = |line: &str| handle_line(ctx, &permission_mode, &mut stream, line);
    let result = run_harness(
        ctx,
        HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    if result.code != 0 {
        anyhow::bail!(fail_message(&result, "claude", &stream.last_error));
    }
    finalize_run(ctx, &stream.last_text, stream.tool_calls, "Claude Code finished without file changes.").await
}

fn handle_line(ctx: &AdapterContext, permission_mode: &str, stream: &mut Stream, line: &str) {
    let Ok(event) = serde_json::from_str::<Value>(line) else { return };
    let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
    match kind {
        "system" if event.get("subtype").and_then(Value::as_str) == Some("init") => {
            let session = str_of(event.get("session_id"));
            if !session.is_empty() {
                ctx.emit("session.started", json!({ "sessionId": session, "resumable": true, "resumed": ctx.resume_session_id.is_some() }));
            }
            let mode = event.get("permissionMode").and_then(Value::as_str).unwrap_or(permission_mode);
            ctx.progress(format!("Claude session {} · {mode}", session.chars().take(8).collect::<String>()));
        }
        "assistant" => {
            for block in event.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                let block_type = block.get("type").and_then(Value::as_str).unwrap_or_default();
                let thinking = str_of(block.get("thinking").filter(|v| !v.is_null()).or(block.get("text")));
                if matches!(block_type, "thinking" | "reasoning") && !thinking.trim().is_empty() {
                    ctx.emit("agent.thinking", json!({ "text": thinking }));
                } else if block_type == "text" && !str_of(block.get("text")).trim().is_empty() {
                    stream.last_text = str_of(block.get("text"));
                    ctx.emit("agent.message", json!({ "text": stream.last_text }));
                } else if block_type == "tool_use" {
                    stream.tool_calls += 1;
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    ctx.emit("tool.call", json!({ "name": name, "args": input, "ok": true, "output": "" }));
                }
            }
        }
        "user" => {
            // Tool results come back as user messages; surface failures only.
            for block in event.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                if block.get("type").and_then(Value::as_str) == Some("tool_result") && autopilot_contracts::js::truthy(block.get("is_error")) {
                    let output = autopilot_contracts::js::truncate(&str_of(block.get("content")), 2000);
                    ctx.emit("tool.call", json!({ "name": "tool_result", "args": {}, "ok": false, "output": output }));
                }
            }
        }
        "result" => {
            let subtype = event.get("subtype").and_then(Value::as_str);
            if autopilot_contracts::js::truthy(event.get("is_error")) || subtype.is_some_and(|s| !s.is_empty() && s != "success") {
                let reason = ["result", "error", "subtype"].iter().find_map(|key| event.get(*key).filter(|v| !v.is_null()));
                stream.last_error = reason.map(|value| str_of(Some(value))).unwrap_or_else(|| "run failed".into());
                ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
            } else if let Some(result) = event.get("result").and_then(Value::as_str).filter(|text| !text.trim().is_empty()) {
                stream.last_text = result.to_owned();
            }
        }
        "error" => {
            let message = event.pointer("/error/message").or(event.get("message")).filter(|v| !v.is_null());
            stream.last_error = message.map(|value| str_of(Some(value))).unwrap_or_else(|| "unknown error".into());
            ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use autopilot_worker_kit::testing::{context_with, Recorded};

    /// Drives the real `claude` CLI on this machine's login; spends tokens.
    /// `cargo test -p autopilot-worker-harness-claude -- --ignored`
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
}
