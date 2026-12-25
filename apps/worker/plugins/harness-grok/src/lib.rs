
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessModel, HarnessModelCatalog};
use autopilot_worker_kit::autopilot_mcp::{self, toml_servers, with_toml_servers, Servers};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::mcp::{RunMcp, RunMcpServer};
use autopilot_worker_kit::env::{merged, process_env, Env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::harness::{declared_sign_in, definitions_from_json, harness_config_env, helper_command};
use autopilot_worker_kit::homes::{harness_home, link_into, remove_path, Link};
use autopilot_worker_kit::loose::{read_loose, Loose, LooseShape};
use autopilot_worker_kit::tool_calls::{result_text, ToolCallRef, ToolCallResult, ToolCalls};
use autopilot_worker_kit::models::{
    clean_lines, cli_model_catalog, dedupe, default_model_line, from_id, is_bullet, is_list_heading, model_id_str, strip_bullet, strip_default_mark, ModelProbe,
};
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::private_file;
use autopilot_worker_kit::profile::apply_profile;
use autopilot_worker_kit::sessions::{percent_encoded, read_below, report_session, write_below, SessionFile};
use autopilot_worker_kit::run::{credential_env, extra_args, harness_exit, harness_model, list_setting, run_harness, subscription_billing, vault_credential, HarnessRun};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult, WorkerHarness, WorkerPlugin};
use serde_json::{json, Value};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-grok/definition.json");

pub struct Grok;

#[async_trait]
impl WorkerHarness for Grok {
    fn id(&self) -> &'static str {
        "grok"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        run(ctx).await
    }

    async fn models(&self, harness: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe) -> Option<anyhow::Result<HarnessModelCatalog>> {
        let env = harness_config_env(self, config_path);
        Some(Ok(cli_model_catalog(harness, &["models".into()], parse_grok_models, &env, probe).await))
    }

    async fn helper(&self, _args: &[String]) -> Option<i32> {
        Some(broker_helper().await)
    }

    async fn export_session(&self, ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
        let mut files = read_below(&sessions_dir(ctx, &home(ctx).await?.dir).await?, Path::new(session_id))?;
        files.retain(|file| !file.path.ends_with(LOCK));
        Ok(files)
    }

    async fn import_session(&self, ctx: &AdapterContext, session_id: &str, _from: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
        if files.is_empty() || !files.iter().all(|file| Path::new(&file.path).starts_with(session_id)) {
            return Ok(false);
        }
        write_below(&sessions_dir(ctx, &home(ctx).await?.dir).await?, files)?;
        Ok(true)
    }

    fn own_mcp_servers(&self) -> anyhow::Result<Servers> {
        toml_servers(&ambient_home().join(CONFIG_FILE))
    }

    /// `grok mcp add` writes the file again without the user's comments.
    async fn add_mcp_server(&self, _binary: &str, server: &RunMcpServer) -> anyhow::Result<()> {
        let file = ambient_home().join(CONFIG_FILE);
        let text = with_toml_servers(&autopilot_mcp::read(&file)?, [server])?;
        Ok(tokio::fs::write(&file, text).await?)
    }

    /// Grok keeps its login nowhere else.
    fn signed_in(&self) -> Option<bool> {
        Some(declared_sign_in("grok"))
    }
}

const SIGN_IN_FILE: &str = "auth.json";
/// Names the sign-in file when it is not in `GROK_HOME`.
const SIGN_IN_ENV: &str = "GROK_AUTH_PATH";
const CONFIG_FILE: &str = "config.toml";
const SESSIONS: &str = "sessions";

pub const NOT_SIGNED_IN: &str = "Grok Build is not signed in on this computer. Sign it in from Settings → Computers (an xAI API key or a SuperGrok sign-in, added once for every computer), then retry.";

pub fn plugin() -> WorkerPlugin {
    WorkerPlugin { id: "autopilot.harness-grok", definitions: definitions_from_json(DEFINITION), harnesses: vec![Arc::new(Grok)] }
}

pub fn parse_grok_models(text: &str) -> Vec<HarnessModel> {
    let lines = clean_lines(text);
    let default_id = lines.iter().find_map(|line| default_model_line(line).filter(|id| !id.is_empty()));
    let mut models = Vec::new();
    for raw in &lines {
        if default_model_line(raw).is_some() || !is_bullet(raw) {
            continue;
        }
        let line = strip_bullet(raw);
        if line.is_empty() || is_list_heading(&line) {
            continue;
        }
        let (bare, marked) = strip_default_mark(&line);
        let is_default = marked || Some(&line) == default_id.as_ref();
        if let Some(id) = model_id_str(&bare) {
            let mut model = from_id(&id, Some(&id));
            if is_default {
                model.default = Some(true);
            }
            models.push(model);
        }
    }
    dedupe(models)
}

pub(crate) struct Stream {
    pub last_text: String,
    pub last_error: String,
    pub tools: ToolCalls,
    mcp: RunMcp,
    started: Option<Value>,
    message: String,
    message_open: bool,
    thought: String,
}

impl Stream {
    pub(crate) fn new(tools: ToolCalls) -> Self {
        Self { last_text: String::new(), last_error: String::new(), tools, mcp: RunMcp::default(), started: None, message: String::new(), message_open: false, thought: String::new() }
    }
}

struct Home {
    dir: PathBuf,
    /// The user's own configuration, which `dir` does not have yet.
    config: Option<PathBuf>,
    sign_in: PathBuf,
    profile_env: Env,
    linked: Vec<String>,
}

fn ambient_home() -> PathBuf {
    autopilot_worker_kit::env::raw_var("GROK_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".grok"))
}

/// Grok takes an MCP server for one run only from its home, so a run has a home of its own that links the user's.
async fn home(ctx: &AdapterContext) -> anyhow::Result<Home> {
    let own_sign_in = !vault_credential(ctx) && !subscription_billing(ctx)?;
    let credential_source = match ctx.profile_source().map(PathBuf::from) {
        Some(source) if source.exists() => source,
        _ => ambient_home(),
    };
    let profile_env = apply_profile(ctx).await?;
    let Some(dir) = profile_env.get("GROK_HOME").map(PathBuf::from) else {
        // Windows cannot link the folders without special rights, so there the user's home itself serves.
        let linked_home = !own_sign_in || cfg!(unix);
        if linked_home && own_sign_in {
            tokio::fs::create_dir_all(credential_source.join(SESSIONS)).await?;
        }
        let dir = harness_home(ctx, "grok-home", &credential_source, &[SIGN_IN_FILE, CONFIG_FILE], linked_home).await?;
        let sign_in = if own_sign_in { autopilot_worker_kit::env::raw_var(SIGN_IN_ENV).map_or_else(|| credential_source.join(SIGN_IN_FILE), PathBuf::from) } else { dir.join(SIGN_IN_FILE) };
        return Ok(Home { dir, config: linked_home.then(|| credential_source.join(CONFIG_FILE)), sign_in, profile_env, linked: Vec::new() });
    };
    let credentials = if own_sign_in { vec![Link::file(credential_source.join(SIGN_IN_FILE))] } else { Vec::new() };
    let linked = link_into(&dir, &credentials).await?;
    Ok(Home { config: Some(dir.join(CONFIG_FILE)), sign_in: dir.join(SIGN_IN_FILE), dir, profile_env, linked })
}

/// The user's configuration with the run's servers in it, in the run's home.
fn write_config(ctx: &AdapterContext, home: &Path, own: &Path, tool_env: &Env) -> anyhow::Result<RunMcp> {
    let text = autopilot_mcp::read(own)?;
    let run = RunMcp::for_run(ctx, tool_env, &toml_servers(own).unwrap_or_default());
    let text = with_toml_servers(&text, run.all()).unwrap_or_else(|err| {
        ctx.progress(format!("This run has no MCP servers from Autopilot: {err:#}"));
        text
    });
    private_file::write(&home.join(CONFIG_FILE), text.as_bytes())?;
    Ok(run)
}

const LOCK: &str = ".lock";

/// Grok looks a conversation up only in the folder it names after the checkout.
async fn sessions_dir(ctx: &AdapterContext, home: &Path) -> anyhow::Result<PathBuf> {
    let checkout = tokio::fs::canonicalize(&ctx.worktree).await?.display().to_string();
    Ok(home.join(SESSIONS).join(percent_encoded(&checkout, b"")))
}

async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("grok", "grok");
    let model = harness_model(ctx, "grok");
    let mut args: Vec<String> = vec![
        "-p".into(),
        ctx.prompt.combined.clone(),
        "--output-format".into(),
        "streaming-json".into(),
        "--cwd".into(),
        ctx.worktree.display().to_string(),
        "--always-approve".into(),
    ];
    if let Some(model) = model.as_ref() {
        args.extend(["--model".into(), model.clone()]);
    }
    for rule in list_setting(ctx, "allow") {
        args.extend(["--allow".into(), rule]);
    }
    args.extend(extra_args(ctx));

    let using_vault = vault_credential(ctx);
    let using_broker = subscription_billing(ctx)?;
    let Home { dir: grok_home, config, sign_in, profile_env, linked } = home(ctx).await?;
    let tool_env = agent_tool_env(ctx).await?;
    let mut mcp = RunMcp::default();
    if let Some(config) = config {
        mcp = write_config(ctx, &grok_home, &config, &tool_env)?;
    } else if let Some(project) = ctx.mcp.as_ref().filter(|project| !project.servers.is_empty()) {
        ctx.progress(format!("Grok takes no MCP servers for one run on Windows, so it does not have the project's. {}", project.summary()));
    }
    // With no login, Grok would only fail later with advice to log in by hand.
    let ambient_key = ["XAI_API_KEY", "GROK_CODE_XAI_API_KEY"].iter().any(|name| autopilot_worker_kit::env::var(name).is_some());
    if !using_vault && !using_broker && !ambient_key && !sign_in.is_file() {
        anyhow::bail!(NOT_SIGNED_IN);
    }
    if !linked.is_empty() {
        ctx.progress(format!("Grok credentials linked: {}", linked.join(", ")));
    }
    if using_vault {
        if let Some(credential) = ctx.credential.as_ref() {
            ctx.progress(format!("Using the profile credential {}; no local Grok auth.json is read.", credential.env_var));
        }
    }
    if using_broker {
        remove_path(&grok_home.join(SIGN_IN_FILE)).await;
        let label = ctx.billing.as_ref().map(|billing| billing.label.clone()).unwrap_or_default();
        ctx.progress(format!("Billing: {label}. Grok mints through the credential broker; no local login is read."));
    }

    let mut env = merged(merged(merged(merged(process_env(), profile_env), tool_env), credential_env(ctx, "grok")), [
        ("GROK_HOME", grok_home.display().to_string()),
        ("NO_COLOR", "1".into()),
    ]);
    if sign_in.is_file() {
        env.insert(SIGN_IN_ENV.into(), sign_in.display().to_string());
    } else {
        env.remove(SIGN_IN_ENV);
    }
    if using_broker {
        env.remove("XAI_API_KEY");
        env.remove("GROK_CODE_XAI_API_KEY");
        let base = ctx.control_base.as_deref().unwrap_or_default().trim_end_matches('/');
        env.insert("GROK_AUTH_PROVIDER_COMMAND".into(), helper_command("grok")?);
        env.insert("GROK_AUTH_PROVIDER_LABEL".into(), "Autopilot broker".into());
        env.insert("AUTOPILOT_BROKER_MINT_URL".into(), format!("{base}/api/broker/mint"));
        env.insert("AUTOPILOT_BROKER_MINT_TOKEN".into(), ctx.broker.as_ref().map(|b| b.token.clone()).unwrap_or_default());
        env.insert("AUTOPILOT_BROKER_BUDGET_MS".into(), "3500".into());
    }

    let held = sessions_dir(ctx, &grok_home).await?;
    let resumed = ctx.resume_session_id.as_ref().filter(|session| held.join(session).is_dir());
    if ctx.resume_session_id.is_some() && resumed.is_none() {
        ctx.progress("The earlier Grok session is not on this computer; starting a new one.");
    }
    let session = resumed.cloned().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    args.extend([if resumed.is_some() { "--resume" } else { "--session-id" }.into(), session.clone()]);
    ctx.step(format!("Starting Grok Build ({})", model.as_deref().unwrap_or("default model")), 1, 3);
    let mut stream = Stream { mcp, ..Stream::new(ToolCalls::new()) };
    let mut reported = false;
    let mut on_line = |line: &str| {
        if !reported && line.starts_with('{') {
            reported = true;
            report_session(ctx, &session);
        }
        handle_line(ctx, &mut stream, line)
    };
    let result = run_harness(
        ctx,
        HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    finish_stream(ctx, &mut stream);
    if result.code != 0 {
        return Err(harness_exit(&result, "grok", &stream.last_error));
    }
    finalize_run(ctx, &stream.last_text, stream.tools.count, "Grok finished without file changes.").await
}

const SHAPE: LooseShape = LooseShape {
    reasoning: &["/data", "/text", "/content", "/delta/text"],
    text: &["/data", "/text", "/content", "/delta/text", "/message/text"],
    tool_trigger: &["/tool", "/name", "/call/tool", "/message/tool"],
};

/// Grok lists its tools again as each server starts, and does not say when one fails.
fn report_servers(ctx: &AdapterContext, stream: &mut Stream, tools: &Value) {
    let has_tool = |key: &str| tools.as_array().into_iter().flatten().filter_map(Value::as_str).any(|tool| tool.strip_prefix(key).is_some_and(|rest| rest.starts_with("__")));
    let report = stream.mcp.start_report(|key| has_tool(key).then_some(true));
    if report.is_some() && report != stream.started {
        stream.started = report.clone();
        ctx.emit("run.progress", report.unwrap_or_default());
    }
}

pub(crate) fn handle_line(ctx: &AdapterContext, stream: &mut Stream, line: &str) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        if !line.trim().is_empty() {
            close_answer(ctx, stream);
            stream.message = line.trim().to_owned();
            emit_message(ctx, stream, false);
        }
        return;
    };
    let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
    if kind == "available_commands" {
        report_servers(ctx, stream, &event["tools"]);
        return;
    }
    if event.get("toolCallId").is_some() {
        if kind != "tool_call_update" {
            close_answer(ctx, stream);
        }
        acp_tool_event(ctx, stream, &event);
        return;
    }
    if matches!(kind, "usage" | "end") {
        close_answer(ctx, stream);
        return;
    }
    if matches!(kind, "thought" | "thinking" | "reasoning") {
        if let Some(chunk) = stream_piece(&event) {
            if !chunk.is_empty() {
                stream.thought = accumulate(&stream.thought, &chunk);
            }
            return;
        }
    }
    if kind == "text" {
        if let Some(chunk) = stream_piece(&event) {
            if !chunk.is_empty() {
                close_thought(ctx, stream);
                stream.message = accumulate(&stream.message, &chunk);
                emit_message(ctx, stream, true);
            }
            return;
        }
    }
    match read_loose(&event, &SHAPE) {
        Loose::Error(message) => {
            close_answer(ctx, stream);
            stream.last_error = message;
            ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
        }
        Loose::Thinking(text) => stream.thought = accumulate(&stream.thought, &text),
        Loose::Text(text) => {
            close_thought(ctx, stream);
            stream.message = accumulate(&stream.message, &text);
            emit_message(ctx, stream, true);
        }
        Loose::Tool => {
            close_answer(ctx, stream);
            stream.tools.observe(ctx, &event);
        }
        Loose::Other => {}
    }
}

fn accumulate(current: &str, chunk: &str) -> String {
    if chunk.len() > current.len() && chunk.starts_with(current) {
        return chunk.to_owned();
    }
    let mut combined = String::with_capacity(current.len() + chunk.len());
    combined.push_str(current);
    combined.push_str(chunk);
    combined
}

fn stream_piece(event: &Value) -> Option<String> {
    for key in ["data", "text", "content"] {
        if let Some(text) = event.get(key).and_then(Value::as_str) {
            return Some(text.to_owned());
        }
    }
    event.pointer("/delta/text").or_else(|| event.pointer("/message/text")).and_then(Value::as_str).map(str::to_owned)
}

fn emit_message(ctx: &AdapterContext, stream: &mut Stream, partial: bool) {
    if stream.message.is_empty() {
        stream.message_open = false;
        return;
    }
    stream.last_text = stream.message.clone();
    ctx.emit("agent.message", json!({ "text": stream.message, "partial": partial }));
    stream.message_open = partial;
    if !partial {
        stream.message.clear();
    }
}

fn close_message(ctx: &AdapterContext, stream: &mut Stream) {
    if stream.message_open || !stream.message.is_empty() {
        emit_message(ctx, stream, false);
    }
}

fn close_thought(ctx: &AdapterContext, stream: &mut Stream) {
    if stream.thought.trim().is_empty() {
        stream.thought.clear();
        return;
    }
    ctx.emit("agent.thinking", json!({ "text": stream.thought }));
    stream.thought.clear();
}

fn close_answer(ctx: &AdapterContext, stream: &mut Stream) {
    close_thought(ctx, stream);
    close_message(ctx, stream);
}

pub(crate) fn finish_stream(ctx: &AdapterContext, stream: &mut Stream) {
    close_answer(ctx, stream);
}

fn acp_content_text(content: Option<&Value>) -> String {
    let Some(Value::Array(blocks)) = content else { return String::new() };
    blocks
        .iter()
        .filter_map(|block| block.pointer("/content/text").or_else(|| block.get("text")).and_then(Value::as_str))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn acp_tool_event(ctx: &AdapterContext, stream: &mut Stream, event: &Value) {
    let text = |key: &str| event.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let call_id = text("toolCallId");
    let status = text("status").unwrap_or_default().to_lowercase();
    let terminal = matches!(status.as_str(), "completed" | "complete" | "success" | "done" | "failed" | "error");
    if event.get("type").and_then(Value::as_str) == Some("tool_call_update") {
        if !terminal {
            return;
        }
        let content = acp_content_text(event.get("content"));
        let output = if content.is_empty() { event.get("rawOutput").filter(|v| !v.is_null()).cloned() } else { Some(Value::String(content)) };
        let output = output.map(|v| Value::String(result_text(Some(&v))));
        let call = ToolCallRef { call_id, name: text("toolName").or_else(|| text("title")), args: event.get("rawInput").cloned() };
        let result = ToolCallResult { ok: Some(!matches!(status.as_str(), "failed" | "error")), output, ..Default::default() };
        stream.tools.completed(ctx, call, result, None);
        return;
    }
    let call = ToolCallRef { call_id, name: text("toolName").or_else(|| text("title")), args: event.get("rawInput").cloned() };
    stream.tools.started(ctx, call, None);
}

/// Grok runs it on a background refresh and kills it after a few seconds, so it prints one JSON object and never waits.
pub async fn broker_helper() -> i32 {
    let fail = |message: &str| {
        eprintln!("autopilot broker helper: {message}");
        1
    };
    let url = std::env::var("AUTOPILOT_BROKER_MINT_URL").unwrap_or_default();
    let token = std::env::var("AUTOPILOT_BROKER_MINT_TOKEN").unwrap_or_default();
    let budget: f64 = std::env::var("AUTOPILOT_BROKER_BUDGET_MS").unwrap_or_else(|_| "3500".into()).parse().unwrap_or(f64::NAN);
    if url.is_empty() {
        return fail("AUTOPILOT_BROKER_MINT_URL is not set");
    }
    if token.is_empty() {
        return fail("AUTOPILOT_BROKER_MINT_TOKEN is not set");
    }
    if !budget.is_finite() || budget <= 0.0 || budget > 6000.0 {
        return fail("AUTOPILOT_BROKER_BUDGET_MS must be between 1 and 6000");
    }
    let force = std::env::var("GROK_AUTH_EXPIRED").as_deref() == Ok("1");
    let request = autopilot_worker_kit::http::client()
        .post(&url)
        .bearer_auth(&token)
        .json(&json!({ "forceRefresh": force }))
        .timeout(Duration::from_millis(budget as u64));
    let response = match request.send().await {
        Ok(response) => response,
        Err(err) if err.is_timeout() => return fail(&format!("broker did not answer within {budget}ms")),
        Err(_) => return fail("broker request failed"),
    };
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_else(|_| json!({}));
    let Some(access) = body.get("accessToken").and_then(Value::as_str).filter(|t| status.is_success() && !t.is_empty()) else {
        let error = body.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned);
        return fail(&error.unwrap_or_else(|| format!("broker answered HTTP {}", status.as_u16())));
    };
    let expires = body.get("expiresAt").and_then(Value::as_str).and_then(autopilot_contracts::js::parse_date_ms);
    let seconds = match expires {
        Some(at) => (((at - autopilot_contracts::js::now_ms()) / 1000.0).floor() as i64).max(30),
        None => 30 * 60,
    };
    // `expires_in` stops a stale token being reused after the broker's own expiry.
    println!("{}", json!({ "access_token": access, "expires_in": seconds, "issuer": "autopilot-broker" }));
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_worker_kit::testing;

    #[test]
    fn tool_events_pair_by_id_and_keep_exit_code_and_duration() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;
        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let ctx = autopilot_worker_kit::testing::context_with(std::path::Path::new("/repo"), sink.clone());
        let clock = Arc::new(AtomicU64::new(0));
        let reader = clock.clone();
        let mut stream = Stream::new(ToolCalls::with_clock(Box::new(move || reader.load(Ordering::SeqCst) as f64)));
        handle_line(&ctx, &mut stream, &json!({ "type": "tool_call", "id": "call_1", "name": "run_command", "arguments": { "command": "ls" } }).to_string());
        clock.store(700, Ordering::SeqCst);
        handle_line(&ctx, &mut stream, &json!({ "type": "tool_result", "id": "call_1", "name": "run_command", "output": "a\n", "exit_code": 0 }).to_string());
        handle_line(&ctx, &mut stream, &json!({ "type": "tool_result", "name": "read_file", "status": "error", "output": "denied", "duration_ms": 12 }).to_string());
        let calls: Vec<Value> = sink.events.lock().unwrap().iter().filter(|(k, _)| k == "tool.call").map(|(_, p)| Value::Object(p.clone())).collect();
        assert_eq!(
            calls,
            [
                json!({ "name": "run_command", "args": { "command": "ls" }, "ok": true, "output": "", "callId": "call_1", "phase": "started" }),
                json!({ "name": "run_command", "args": {}, "ok": true, "output": "a\n", "phase": "completed", "callId": "call_1", "durationMs": 700, "exitCode": 0 }),
                json!({ "name": "read_file", "args": {}, "ok": false, "output": "denied", "phase": "completed", "durationMs": 12 }),
            ]
        );
        assert_eq!(stream.tools.count, 2);
    }

    #[tokio::test]
    async fn a_moved_conversation_is_where_grok_looks_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = |name: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            autopilot_worker_kit::testing::context_with_own_home(&path, "grok", "GROK_HOME")
        };
        let (old, new) = (checkout("old"), checkout("a new+one"));
        let held = sessions_dir(&old, &home(&old).await.unwrap().dir).await.unwrap();
        std::fs::create_dir_all(held.join("s-1")).unwrap();
        std::fs::write(held.join("s-1/chat_history.jsonl"), "marmalade").unwrap();
        std::fs::write(held.join("s-1/chat_history.jsonl.lock"), "").unwrap();

        let files = Grok.export_session(&old, "s-1").await.unwrap();
        assert_eq!(files, [SessionFile { path: "s-1/chat_history.jsonl".into(), bytes: b"marmalade".to_vec() }]);
        assert!(Grok.import_session(&new, "s-1", "", &files).await.unwrap());
        assert_eq!(Grok.export_session(&new, "s-1").await.unwrap(), files);
        let landed = sessions_dir(&new, &home(&new).await.unwrap().dir).await.unwrap();
        assert!(landed.parent().unwrap().ends_with("sessions") && landed.display().to_string().ends_with("%2Fa%20new%2Bone"), "{}", landed.display());
        assert!(!Grok.import_session(&new, "s-2", "", &files).await.unwrap(), "another conversation's files are not this one");
        assert!(!Grok.import_session(&new, "s-1", "", &[]).await.unwrap());
    }

    #[test]
    fn streaming_json_tool_calls_carry_name_input_and_output() {
        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let ctx = autopilot_worker_kit::testing::context_with(std::path::Path::new("/repo"), sink.clone());
        let mut stream = Stream::new(ToolCalls::new());
        let lines = [
            json!({"type":"tool_call","toolCallId":"c1","title":"Read","kind":"read","status":"in_progress","toolName":"read_file","rawInput":{"path":"src/main.rs"},"content":[],"locations":[]}),
            json!({"type":"tool_call_update","toolCallId":"c1","status":"in_progress","content":[],"locations":[]}),
            json!({"type":"tool_call_update","toolCallId":"c1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"fn main() {}"}}],"rawOutput":{"lines":1}}),
            json!({"type":"tool_call","toolCallId":"c2","toolName":"run_terminal_cmd","rawInput":{"command":"ls"}}),
            json!({"type":"tool_call_update","toolCallId":"c2","status":"completed","content":[],"rawOutput":{"stdout":"a\n"}}),
            json!({"type":"text","data":"Done"}),
        ];
        for line in lines {
            handle_line(&ctx, &mut stream, &line.to_string());
        }
        let events = sink.events.lock().unwrap();
        let calls: Vec<&serde_json::Map<String, Value>> = events.iter().filter(|(k, _)| k == "tool.call").map(|(_, p)| p).collect();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0]["name"], "read_file");
        assert_eq!(calls[0]["args"], json!({"path":"src/main.rs"}));
        assert_eq!(calls[1]["output"], "fn main() {}");
        assert_eq!(calls[1]["name"], "read_file");
        assert_eq!(calls[3]["output"], json!({"stdout":"a\n"}).to_string());
        assert_eq!(stream.last_text, "Done");
        assert_eq!(stream.tools.count, 2);
    }

    #[test]
    fn the_reported_default_is_marked_without_inventing_models() {
        let models = parse_grok_models("You are not authenticated.\n\nDefault model: grok-4.6\n\nAvailable models:\n  * grok-4.6 (default)\n  - grok-4.5\n");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["grok-4.6", "grok-4.5"]);
        assert_eq!(models[0].default, Some(true));
        assert_eq!(models[1].default, None);
    }

    type Played = (String, Vec<(String, serde_json::Map<String, Value>)>);

    fn play(lines: &[Value]) -> Played {
        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let ctx = autopilot_worker_kit::testing::context_with(std::path::Path::new("/repo"), sink.clone());
        let mut stream = Stream::new(ToolCalls::new());
        for line in lines {
            handle_line(&ctx, &mut stream, &line.to_string());
        }
        let events = sink.events.lock().unwrap().clone();
        (stream.last_text, events)
    }

    fn text_chunks(chunks: &[&str]) -> Vec<Value> {
        chunks.iter().map(|chunk| json!({ "type": "text", "data": chunk })).collect()
    }

    fn closed_texts(events: &[(String, serde_json::Map<String, Value>)]) -> Vec<&str> {
        events
            .iter()
            .filter(|(kind, payload)| kind == "agent.message" && payload.get("partial") == Some(&Value::Bool(false)))
            .filter_map(|(_, payload)| payload.get("text").and_then(Value::as_str))
            .collect()
    }

    #[test]
    fn fragmented_text_deltas_combine_into_one_message() {
        let expected = "Here's a `std::io` path";
        for chunks in [vec!["Here", "'s ", "a ", "`", "std", "::", "io", "`", " path"], vec!["Here's a `", "std::io` path"]] {
            let mut lines = text_chunks(&chunks);
            lines.push(json!({ "type": "usage", "messageId": "m1", "stopReason": "end_turn" }));
            let (last_text, events) = play(&lines);
            let messages: Vec<&str> = events.iter().filter(|(kind, _)| kind == "agent.message").filter_map(|(_, payload)| payload.get("text").and_then(Value::as_str)).collect();
            assert!(messages.iter().all(|text| expected.starts_with(text)), "{messages:?}");
            assert_eq!(closed_texts(&events), [expected]);
            assert_eq!(last_text, expected);
        }

        let (last_text, events) = play(&[json!({ "type": "text", "data": "A" }), json!({ "type": "text", "data": " " }), json!({ "type": "text", "data": "B" }), json!({ "type": "usage", "messageId": "m-space", "stopReason": "end_turn" })]);
        assert_eq!(last_text, "A B");
        assert_eq!(closed_texts(&events), ["A B"]);

        let (last_text, events) = play(&[json!({ "type": "text", "data": "Hel" }), json!({ "type": "text", "data": "Hello" }), json!({ "type": "usage", "messageId": "m-snap", "stopReason": "end_turn" })]);
        assert_eq!(last_text, "Hello");
        assert_eq!(closed_texts(&events), ["Hello"]);

        let (last_text, events) = play(&[json!({ "type": "text", "data": "Ha" }), json!({ "type": "text", "data": "Ha" }), json!({ "type": "usage", "messageId": "m-delta", "stopReason": "end_turn" })]);
        assert_eq!(last_text, "HaHa");
        assert_eq!(closed_texts(&events), ["HaHa"]);

        let (last_text, events) = play(&[
            json!({ "type": "thought", "data": "look " }),
            json!({ "type": "thought", "data": "around" }),
            json!({ "type": "text", "data": "Before" }),
            json!({ "type": "tool_call", "toolCallId": "c1", "toolName": "read_file", "rawInput": { "path": "a.rs" } }),
            json!({ "type": "text", "data": "After " }),
            json!({ "type": "text", "data": "the call" }),
            json!({ "type": "end", "stopReason": "end_turn" }),
        ]);
        assert_eq!(closed_texts(&events), ["Before", "After the call"]);
        assert_eq!(last_text, "After the call");
        let thoughts: Vec<&str> = events.iter().filter(|(kind, _)| kind == "agent.thinking").filter_map(|(_, payload)| payload.get("text").and_then(Value::as_str)).collect();
        assert_eq!(thoughts, ["look around"]);

        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let ctx = autopilot_worker_kit::testing::context_with(std::path::Path::new("/repo"), sink.clone());
        let mut stream = Stream::new(ToolCalls::new());
        handle_line(&ctx, &mut stream, &json!({ "type": "text", "data": "Done" }).to_string());
        finish_stream(&ctx, &mut stream);
        let events = sink.events.lock().unwrap().clone();
        assert_eq!(closed_texts(&events), ["Done"]);
        assert_eq!(stream.last_text, "Done");
    }

    #[test]
    fn a_server_that_started_is_reported_once() {
        let sink = Arc::new(testing::Recorded::default());
        let ctx = testing::context_with(Path::new("/repo"), sink.clone());
        let mut stream = Stream { mcp: testing::project_servers(), ..Stream::new(ToolCalls::new()) };
        for tools in [json!(["grep"]), json!(["grep", "notes__find"]), json!(["grep", "notes__find", "notes2__find"])] {
            handle_line(&ctx, &mut stream, &json!({ "type": "available_commands", "tools": tools }).to_string());
        }
        let events = sink.events.lock().unwrap();
        assert_eq!(events.iter().map(|(_, payload)| &payload["mcp"]).collect::<Vec<_>>(), [&json!([{ "id": "pmcp_notes", "error": null }])]);
    }

    #[test]
    fn the_runs_home_gets_the_servers_and_the_users_file_stays_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let (own, home) = (dir.path().join("own.toml"), dir.path().join("home"));
        std::fs::create_dir_all(&home).unwrap();
        let mut ctx = testing::context(dir.path());
        ctx.mcp = Some(testing::project_servers());
        let tool_env = testing::run_tools();
        let text = "# mine\n[mcp_servers.notes]\ncommand = \"mine\"\n";
        std::fs::write(&own, text).unwrap();
        write_config(&ctx, &home, &own, &tool_env).unwrap();
        let servers = toml_servers(&home.join(CONFIG_FILE)).unwrap();
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["notes", "notes-2", "tracker", "autopilot"]);
        assert_eq!(servers["notes"], json!({ "command": "mine" }));
        assert_eq!(servers["notes-2"], json!({ "env": { "NOTES_KEY": "key-1" }, "command": "npx", "args": ["notes"] }));
        assert_eq!(servers["tracker"], json!({ "headers": { "Authorization": "Bearer token-1" }, "url": "https://tracker.example/mcp" }));
        assert_eq!(std::fs::read_to_string(&own).unwrap(), text);

        std::fs::write(&own, "not toml").unwrap();
        write_config(&ctx, &home, &own, &tool_env).unwrap();
        assert_eq!(std::fs::read_to_string(home.join(CONFIG_FILE)).unwrap(), "not toml", "Grok says itself what is wrong with it");
    }
}
