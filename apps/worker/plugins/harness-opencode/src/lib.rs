
mod local;

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::Context;
use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessModel, HarnessModelCatalog};
use autopilot_contracts::project_mcps::ProjectMcpTransport;
use autopilot_worker_kit::autopilot_mcp::{json_servers, Servers};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::command::{output, CommandOptions};
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::harness::{definitions_from_json, harness_config_env};
use autopilot_worker_kit::homes::session_home;
use autopilot_worker_kit::json::str_of;
use autopilot_worker_kit::mcp::{RunMcp, RunMcpServer};
use autopilot_worker_kit::models::{clean_lines, cli_model_catalog, dedupe, from_id, strip_bullet, LiveProbe, ModelProbe};
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::profile::apply_profile;
use autopilot_worker_kit::sessions::{report_session, SessionFile};
use autopilot_worker_kit::run::{credential_env, harness_exit, run_harness, setting, HarnessExit, HarnessRun};
use autopilot_worker_kit::tool_calls::{edit_from_diff, worktree_path, ToolCallRef, ToolCallResult, ToolCalls};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult, Env, WorkerHarness, WorkerPlugin};
use regex::Regex;
use serde_json::{json, Value};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-opencode/definition.json");

pub struct OpenCode;

/// OpenCode merges this into every configuration it finds.
const CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";

fn own_servers(config: &Path) -> anyhow::Result<Servers> {
    let mut servers = Servers::new();
    for file in ["config.json", "opencode.json", "opencode.jsonc"] {
        servers.extend(json_servers(&config.join("opencode").join(file), "mcp")?);
    }
    Ok(servers)
}

fn config_home(env: &Env) -> PathBuf {
    env.get("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()).map_or_else(|| home_dir().join(".config"), PathBuf::from)
}

fn entry(server: &RunMcpServer) -> Value {
    match server.transport {
        ProjectMcpTransport::Stdio => json!({ "type": "local", "command": server.command_line(), "environment": server.variables() }),
        ProjectMcpTransport::Http => json!({ "type": "remote", "url": server.url, "headers": server.headers() }),
    }
}

/// The user's own overlay, if they have one, with the run's servers in it.
fn add_servers(ctx: &AdapterContext, env: &mut Env) -> anyhow::Result<()> {
    let own = env.get(CONFIG_CONTENT_ENV).filter(|text| !text.trim().is_empty());
    let mut content: Value = own.map_or(Ok(json!({})), |text| serde_json::from_str(text))?;
    let overlay = content.as_object_mut().and_then(|config| config.entry("mcp").or_insert_with(|| json!({})).as_object_mut());
    let overlay = overlay.with_context(|| format!("{CONFIG_CONTENT_ENV} is not a configuration"))?;
    let mut own = own_servers(&config_home(env)).unwrap_or_default();
    own.extend(overlay.clone());
    let run = RunMcp::for_run(ctx, env, &own);
    if run.all().next().is_some() {
        overlay.extend(run.all().map(|server| (server.key.clone(), entry(server))));
        env.insert(CONFIG_CONTENT_ENV.into(), content.to_string());
    }
    Ok(())
}

#[async_trait]
impl WorkerHarness for OpenCode {
    fn own_mcp_servers(&self) -> anyhow::Result<Servers> {
        own_servers(&config_home(&process_env()))
    }


    fn id(&self) -> &'static str {
        "opencode"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        run(ctx).await
    }

    async fn export_session(&self, ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
        export_session(ctx, session_id).await
    }

    async fn import_session(&self, ctx: &AdapterContext, session_id: &str, _from: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
        import_session(ctx, session_id, files).await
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

const SESSION_FILE: &str = "session.json";
const SESSION_LIMIT: Duration = Duration::from_secs(60);

/// OpenCode keeps conversations in a database, which its own commands read and write for the folder they run in.
async fn session_command(ctx: &AdapterContext, args: &[&str]) -> anyhow::Result<Option<String>> {
    let env = merged(merged(process_env(), apply_profile(ctx).await?), credential_env(ctx, "opencode"));
    let options = CommandOptions { cwd: Some(&ctx.worktree), full_env: Some(&env), timeout: Some(SESSION_LIMIT), ..Default::default() };
    let done = output(&harness_binary("opencode", "opencode"), args, options).await;
    Ok(done.ok().then_some(done.stdout))
}

async fn export_session(ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
    let exported = session_command(ctx, &["export", session_id]).await?;
    let whole = exported.filter(|text| serde_json::from_str::<Value>(text).is_ok());
    Ok(whole.map(|text| SessionFile { path: SESSION_FILE.into(), bytes: text.into_bytes() }).into_iter().collect())
}

async fn import_session(ctx: &AdapterContext, session_id: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
    let Some(file) = files.iter().find(|file| file.path == SESSION_FILE) else { return Ok(false) };
    let path = session_home(ctx, "opencode-moved").await?.join(format!("{session_id}.json"));
    tokio::fs::write(&path, &file.bytes).await?;
    let imported = session_command(ctx, &["import", &path.display().to_string()]).await?;
    tokio::fs::remove_file(&path).await?;
    Ok(imported.is_some())
}

async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("opencode", "opencode");
    let (model, server) = run_model(ctx)?;
    if let Some(item) = server.as_ref() {
        local::preflight(&LiveProbe, item).await.map_err(anyhow::Error::msg)?;
    }
    ctx.step(format!("Starting OpenCode ({model})"), 1, 3);
    let profile_env = apply_profile(ctx).await?;
    let imported_config = profile_env.get("XDG_CONFIG_HOME").cloned();
    let tool_env = agent_tool_env(ctx).await?;
    let mut env = merged(
        merged(merged(merged(process_env(), profile_env), tool_env), credential_env(ctx, "opencode")),
        [("NO_COLOR", "1"), ("CI", "1")],
    );
    if let Some(item) = server.as_ref() {
        let config_home = match imported_config {
            Some(path) => PathBuf::from(path),
            None => {
                let path = session_home(ctx, "opencode-home").await?.join("config");
                env.insert("XDG_CONFIG_HOME".into(), path.display().to_string());
                path
            }
        };
        local::write_provider(&config_home, &item.base_url, &item.model_id).await?;
        ctx.progress(format!("Local model {} at {}", item.model, local::host_label(&item.base_url)));
    }
    if let Err(err) = add_servers(ctx, &mut env) {
        ctx.progress(format!("This run has no MCP servers from Autopilot: {err:#}"));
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
            report_session(ctx, session);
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
    use autopilot_worker_kit::testing;
    use autopilot_worker_kit::tools::command_file;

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

    #[cfg(unix)]
    #[tokio::test]
    async fn a_moved_conversation_goes_through_opencodes_own_export_and_import() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("opencode");
        let script = "#!/bin/sh\ncase \"$1 $2\" in\n'export ses_1') echo '{\"info\":{\"id\":\"ses_1\"}}' ;;\nexport*) echo 'Session not found' ;;\nimport*) cp \"$2\" \"$PWD/imported.json\" ;;\nesac\n";
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let found = json!([{ "id": "opencode", "name": "OpenCode", "installed": true, "status": "ready", "path": binary, "others": [], "version": null, "adapter": "opencode", "detail": "", "homepage": "", "checkedAt": "" }]);
        autopilot_worker_kit::binaries::record_verified_binaries(&serde_json::from_value::<Vec<DetectedHarness>>(found).unwrap());

        let ctx = autopilot_worker_kit::testing::context_with_own_home(dir.path(), "opencode", "OPENCODE_CONFIG_DIR");
        let files = export_session(&ctx, "ses_1").await.unwrap();
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(import_session(&ctx, "ses_1", &files).await.unwrap());
        assert_eq!(std::fs::read(dir.path().join("imported.json")).unwrap(), files[0].bytes);
        assert!(export_session(&ctx, "ses_2").await.unwrap().is_empty(), "words are not a conversation");
        assert!(!import_session(&ctx, "ses_1", &[]).await.unwrap());
    }

    #[test]
    fn the_runs_servers_join_the_users_own_overlay_and_leave_theirs() {
        let config = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(config.path().join("opencode")).unwrap();
        std::fs::write(config.path().join("opencode/opencode.json"), r#"{"mcp":{"notes":{"type":"local","command":["mine"]}}}"#).unwrap();
        let mut ctx = testing::context(Path::new("/repo"));
        ctx.mcp = Some(testing::project_servers());
        let content = |own: &str| {
            let mut env = testing::run_tools();
            env.insert("XDG_CONFIG_HOME".into(), config.path().display().to_string());
            env.insert(CONFIG_CONTENT_ENV.into(), own.into());
            add_servers(&ctx, &mut env).map(|()| serde_json::from_str::<Value>(&env[CONFIG_CONTENT_ENV]).unwrap())
        };
        let mine = json!({ "type": "remote", "url": "https://mine.example/mcp" });
        let merged = content(&json!({ "theme": "x", "mcp": { "tracker": mine } }).to_string()).unwrap();
        let expected = json!({
            "tracker": mine,
            "notes-2": { "type": "local", "command": ["npx", "notes"], "environment": { "NOTES_KEY": "key-1" } },
            "tracker-2": { "type": "remote", "url": "https://tracker.example/mcp", "headers": { "Authorization": "Bearer token-1" } },
            "autopilot": { "type": "local", "command": [command_file(Path::new("/run/bin")), "mcp"], "environment": {} },
        });
        assert_eq!((&merged["theme"], &merged["mcp"]), (&json!("x"), &expected));
        assert_eq!(content("").unwrap()["mcp"].as_object().unwrap().len(), 3);
        assert!(content(r#"{"mcp":1}"#).is_err());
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
