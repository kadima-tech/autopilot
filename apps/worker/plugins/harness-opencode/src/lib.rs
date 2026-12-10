
mod local;

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessModel, HarnessModelCatalog};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::harness::{definitions_from_json, harness_config_env};
use autopilot_worker_kit::homes::session_home;
use autopilot_worker_kit::json::str_of;
use autopilot_worker_kit::models::{clean_lines, cli_model_catalog, dedupe, from_id, strip_bullet, LiveProbe, ModelProbe};
use autopilot_worker_kit::profile::apply_profile;
use autopilot_worker_kit::run::{credential_env, harness_exit, run_harness, setting, HarnessExit, HarnessRun};
use autopilot_worker_kit::tool_calls::{edit_from_diff, worktree_path, ToolCallRef, ToolCallResult, ToolCalls};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult, WorkerHarness, WorkerPlugin};
use regex::Regex;
use serde_json::{json, Value};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-opencode/definition.json");

pub struct OpenCode;

#[async_trait]
impl WorkerHarness for OpenCode {
    fn id(&self) -> &'static str {
        "opencode"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        run(ctx).await
    }

    async fn models(&self, harness: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe) -> Option<anyhow::Result<HarnessModelCatalog>> {
        let env = harness_config_env(self, config_path);
        let mut catalog = cli_model_catalog(harness, &["models".into()], parse_opencode_models, &env, probe).await;
        local::merge_models(&mut catalog, local::discover(probe).await);
        Some(Ok(catalog))
    }
}

pub fn plugin() -> WorkerPlugin {
    WorkerPlugin { id: "autopilot.harness-opencode", definitions: definitions_from_json(DEFINITION), harnesses: vec![Arc::new(OpenCode)] }
}

/// Metadata lines are ignored rather than turned into fake models.
pub fn parse_opencode_models(text: &str) -> Vec<HarnessModel> {
    static MODEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z0-9_.-]+/[A-Za-z0-9_.:/@+-]+)$").unwrap());
    let models = clean_lines(text).iter().map(|raw| strip_bullet(raw)).filter(|line| MODEL.is_match(line)).map(|line| from_id(&line, None)).collect();
    dedupe(models)
}

pub(crate) struct Stream {
    pub error: String,
    pub last_text: String,
    pub tools: ToolCalls,
    reported_session: bool,
}

impl Stream {
    pub(crate) fn new(tools: ToolCalls) -> Self {
        Self { error: String::new(), last_text: String::new(), tools, reported_session: false }
    }
}

fn run_model(ctx: &AdapterContext) -> anyhow::Result<(String, Option<local::LocalModel>)> {
    let base = setting(ctx, "baseUrl");
    let chosen = local::native_model(&ctx.model);
    let chosen = if autopilot_contracts::harness::is_harness_default_model(Some(chosen)) { "" } else { chosen };
    let requested = if chosen.contains('/') || (!chosen.is_empty() && base.is_some()) {
        chosen.to_owned()
    } else {
        autopilot_worker_kit::env::raw_var("OPENCODE_MODEL").unwrap_or_else(|| "opencode/big-pickle".into())
    };
    let item = local::local_model(&requested, base.as_deref()).map_err(anyhow::Error::msg)?;
    let model = item.as_ref().map(|item| item.model.clone()).unwrap_or(requested);
    Ok((model, item))
}

async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("opencode", "opencode");
    let (model, server) = run_model(ctx)?;
    if let Some(item) = server.as_ref() {
        local::preflight(&LiveProbe, item).await.map_err(anyhow::Error::msg)?;
    }
    // Workstream-scoped: OpenCode keeps sessions in XDG_DATA_HOME, so a per-run directory would make the next `--session` unresolvable.
    let home = session_home(ctx, "opencode-home").await?;
    for dir in ["data", "cache", "state"] {
        tokio::fs::create_dir_all(home.join(dir)).await?;
    }
    ctx.step(format!("Starting OpenCode ({model})"), 1, 3);
    let profile_env = match ctx.profile.as_ref() {
        Some(profile) => apply_profile(&ctx.worktree, profile, ctx.is_scratch()).await?,
        None => Default::default(),
    };
    let imported_config = profile_env.get("XDG_CONFIG_HOME").cloned();
    let tool_env = agent_tool_env(ctx).await?;
    let mut env = merged(
        merged(merged(merged(process_env(), profile_env), tool_env), credential_env(ctx, "opencode")),
        [
            ("XDG_DATA_HOME", home.join("data").display().to_string()),
            ("XDG_CACHE_HOME", home.join("cache").display().to_string()),
            ("XDG_STATE_HOME", home.join("state").display().to_string()),
            ("NO_COLOR", "1".into()),
            ("CI", "1".into()),
        ],
    );
    if let Some(item) = server.as_ref() {
        let config_home = match imported_config {
            Some(path) => PathBuf::from(path),
            None => {
                let path = home.join("config");
                env.insert("XDG_CONFIG_HOME".into(), path.display().to_string());
                path
            }
        };
        local::write_provider(&config_home, &item.base_url, &item.model_id).await?;
        ctx.progress(format!("Local model {} at {}", item.model, local::host_label(&item.base_url)));
    }
    let mut args: Vec<String> = vec!["run".into(), "--format".into(), "json".into(), "--dir".into(), ctx.worktree.display().to_string(), "-m".into(), model];
    if let Some(session) = ctx.resume_session_id.as_ref() {
        args.extend(["--session".into(), session.clone()]);
    }
    args.push(ctx.prompt.combined.clone());

    let mut stream = Stream::new(ToolCalls::new());
    let mut on_line = |line: &str| {
        if let Ok(event) = serde_json::from_str::<Value>(line) {
            handle_event(ctx, &mut stream, &event);
        }
    };
    let result = run_harness(
        ctx,
        HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    if result.aborted {
        anyhow::bail!("cancelled by user");
    }
    if result.timeout.is_some() {
        return Err(harness_exit(&result, "opencode", ""));
    }
    if result.code != 0 {
        // The CLI reports actionable failures on stdout as error events.
        let lines: Vec<&str> = result.stderr.split('\n').filter(|l| !l.is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(6)..].join("\n");
        let detail = [stream.error.as_str(), tail.as_str(), "no output"].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
        return Err(HarnessExit { message: format!("opencode exited with {}: {detail}", result.code), detail: detail.to_owned() }.into());
    }
    finalize_run(ctx, &stream.last_text, stream.tools.count, "OpenCode finished without file changes.").await
}

pub(crate) fn handle_event(ctx: &AdapterContext, stream: &mut Stream, event: &Value) {
    let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
    let part = event.get("part");
    if let Some(session) = event.get("sessionID").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        if !stream.reported_session {
            stream.reported_session = true;
            ctx.emit("session.started", json!({ "sessionId": session, "resumable": true, "resumed": ctx.resume_session_id.is_some() }));
        }
    }
    let part_text = || part.and_then(|p| p.get("text")).and_then(Value::as_str).unwrap_or_default().to_owned();
    if kind == "reasoning" || part.and_then(|p| p.get("type")).and_then(Value::as_str) == Some("reasoning") {
        let text = part_text();
        if !text.trim().is_empty() {
            ctx.emit("agent.thinking", json!({ "text": text }));
        }
        return;
    }
    match kind {
        "text" => {
            let text = part_text();
            if !text.trim().is_empty() {
                stream.last_text = text.clone();
                ctx.emit("agent.message", json!({ "text": text }));
            }
        }
        "tool_use" => {
            let tool = part.and_then(|p| p.get("tool")).and_then(Value::as_str).unwrap_or("tool");
            let state = part.and_then(|p| p.get("state"));
            let field = |key: &str| state.and_then(|s| s.get(key)).filter(|v| !v.is_null());
            let time = |key: &str| field("time").and_then(|t| t.get(key)).and_then(Value::as_f64);
            let diff = field("metadata").and_then(|m| m.get("diff")).and_then(Value::as_str).filter(|d| !d.is_empty());
            let raw_file = field("metadata")
                .and_then(|m| m.pointer("/filediff/file"))
                .or(field("input").and_then(|i| i.get("filePath")))
                .map(|v| str_of(Some(v)))
                .unwrap_or_default();
            let file = worktree_path(&ctx.worktree, &raw_file);
            // The CLI prints a tool part once, when the call has finished.
            let call = ToolCallRef {
                call_id: part.and_then(|p| p.get("callID")).and_then(Value::as_str).map(str::to_owned),
                name: Some(tool.to_owned()),
                args: field("input").cloned(),
            };
            let result = ToolCallResult {
                ok: Some(field("status").and_then(Value::as_str) != Some("error")),
                output: field("output").or(field("error")).cloned(),
                exit_code: field("metadata").and_then(|m| m.get("exit")).and_then(Value::as_f64),
                duration_ms: time("start").zip(time("end")).map(|(start, end)| end - start),
                edit: diff.filter(|_| !file.is_empty()).map(|diff| edit_from_diff(&file, diff)),
                ..Default::default()
            };
            stream.tools.completed(ctx, call, result, None);
            if let Some(title) = field("title").map(|t| str_of(Some(t))).filter(|t| !t.is_empty()) {
                ctx.progress(format!("{tool}: {title}"));
            }
        }
        "error" => {
            let error = event.get("error");
            let message = error
                .and_then(|e| e.pointer("/data/message").filter(|v| !v.is_null()).or(e.get("name")).filter(|v| !v.is_null()))
                .map(|v| str_of(Some(v)))
                .unwrap_or_else(|| "unknown error".into());
            stream.error = match error.and_then(|e| e.pointer("/data/ref")).map(|v| str_of(Some(v))).filter(|r| !r.is_empty()) {
                Some(reference) => format!("{message} (ref {reference})"),
                None => message,
            };
            ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.error) }));
        }
        "step_finish" => {
            if let Some(reason) = part.and_then(|p| p.get("reason")).and_then(Value::as_str).filter(|r| !r.is_empty() && *r != "stop") {
                ctx.step(format!("step {reason}"), 1, 3);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_part_is_one_completed_call_with_its_timing_exit_code_and_diff() {
        use std::sync::Arc;
        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let ctx = autopilot_worker_kit::testing::context_with(std::path::Path::new("/repo"), sink.clone());
        let mut stream = Stream::new(ToolCalls::new());
        let tool_use = |id: &str, tool: &str, state: Value| json!({ "type": "tool_use", "sessionID": "ses_1", "part": { "type": "tool", "callID": id, "tool": tool, "state": state } });
        let diff = "--- a.ts\n+++ a.ts\n@@ -1,1 +1,2 @@\n-old\n+new\n+more";
        for event in [
            tool_use("call_1", "bash", json!({ "status": "completed", "input": { "command": "pnpm test", "description": "run the tests" }, "output": "ok\n", "title": "run the tests", "metadata": { "exit": 0 }, "time": { "start": 1000, "end": 9000 } })),
            tool_use("call_2", "edit", json!({ "status": "completed", "input": { "filePath": "/repo/src/a.ts" }, "output": "", "metadata": { "diff": diff, "filediff": { "file": "/repo/src/a.ts" } }, "time": { "start": 9000, "end": 9040 } })),
            tool_use("call_3", "read", json!({ "status": "error", "input": { "filePath": "/repo/missing.ts" }, "error": "File not found", "time": { "start": 1, "end": 3 } })),
        ] {
            handle_event(&ctx, &mut stream, &event);
        }
        let events = sink.events.lock().unwrap();
        let calls: Vec<Value> = events.iter().filter(|(k, _)| k == "tool.call").map(|(_, p)| Value::Object(p.clone())).collect();
        assert_eq!(calls[0], json!({ "name": "bash", "args": { "command": "pnpm test", "description": "run the tests" }, "ok": true, "output": "ok\n", "phase": "completed", "callId": "call_1", "durationMs": 8000, "exitCode": 0 }));
        assert_eq!(calls[1]["edit"], json!({ "path": "src/a.ts", "additions": 2, "deletions": 1, "diff": diff }));
        assert_eq!(calls[1]["durationMs"], json!(40));
        assert_eq!(calls[2], json!({ "name": "read", "args": { "filePath": "/repo/missing.ts" }, "ok": false, "output": "File not found", "phase": "completed", "callId": "call_3", "durationMs": 2 }));
        assert_eq!(stream.tools.count, 3);
        let progress: Vec<&Value> = events.iter().filter(|(k, _)| k == "run.progress").map(|(_, p)| &p["message"]).collect();
        assert_eq!(progress, [&json!("bash: run the tests")]);
    }

    #[test]
    fn model_output_becomes_a_deduped_native_id_list() {
        let models = parse_opencode_models("Available models:\n- opencode/big-pickle\nanthropic/claude-sonnet-4\nopencode/big-pickle\n\u{1b}[2mnot a model\u{1b}[0m\n");
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["opencode/big-pickle", "anthropic/claude-sonnet-4"]);
    }

    #[test]
    fn an_ollama_model_uses_the_local_server_and_another_provider_does_not() {
        let mut ctx = autopilot_worker_kit::testing::context(std::path::Path::new("/repo"));
        ctx.model = "ollama/qwen4:35b-a3b-nvfp4".into();
        let (model, server) = run_model(&ctx).unwrap();
        assert_eq!(model, "ollama/qwen4:35b-a3b-nvfp4");
        assert_eq!(server.unwrap().base_url, local::DEFAULT_BASE);

        let mut settings = serde_json::Map::new();
        settings.insert("baseUrl".into(), json!("http://mac.local:11434"));
        ctx.profile = Some(autopilot_contracts::worker::LeaseProfile {
            config_dir_env: None,
            subdir: None,
            files: Default::default(),
            settings,
            source_path: None,
        });
        ctx.model = "provider/model".into();
        let (model, server) = run_model(&ctx).unwrap();
        assert_eq!(model, "provider/model");
        assert!(server.is_none());

        ctx.model = "qwen4:35b".into();
        let (model, server) = run_model(&ctx).unwrap();
        assert_eq!(model, "ollama/qwen4:35b");
        assert_eq!(server.unwrap().base_url, "http://mac.local:11434/v1");
    }

    #[test]
    fn the_model_stored_on_a_lease_starts_the_same_run_as_the_native_id() {
        let mut ctx = autopilot_worker_kit::testing::context(std::path::Path::new("/repo"));
        ctx.model = "opencode/ollama/qwen4:35b-a3b-nvfp4".into();
        let (model, server) = run_model(&ctx).unwrap();
        assert_eq!(model, "ollama/qwen4:35b-a3b-nvfp4");
        assert!(server.is_some());
        ctx.model = "opencode/big-pickle".into();
        assert_eq!(run_model(&ctx).unwrap().0, "opencode/big-pickle");
        ctx.model = "opencode/default".into();
        assert!(run_model(&ctx).unwrap().1.is_none());
    }
}
