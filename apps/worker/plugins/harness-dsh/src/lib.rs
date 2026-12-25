
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use async_trait::async_trait;
use autopilot_contracts::harness::{
    empty_harness_model_catalog, DetectedHarness, HarnessAllowanceKind, HarnessInstance, HarnessModelCatalog, HarnessModelStatus, HarnessUsage,
    HarnessUsageStatus, HarnessUsageWindow,
};
use autopilot_contracts::project_mcps::ProjectMcpTransport;
use autopilot_worker_kit::sessions::report_session;
use autopilot_worker_kit::autopilot_mcp::{self, Servers};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::mcp::{RunMcp, RunMcpServer};
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::{finalize_run, writable_git_dirs};
use autopilot_worker_kit::harness::definitions_from_json;
use autopilot_worker_kit::homes::session_home;
use autopilot_worker_kit::json::{num, str_of, text};
use autopilot_worker_kit::models::{ok_catalog, parse_provider_models, ModelProbe};
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::private_file;
use autopilot_worker_kit::run::{credential_env, extra_args, harness_exit, run_harness, setting, vault_credential, HarnessRun};
use autopilot_worker_kit::sandbox::sandbox_mode;
use autopilot_worker_kit::tool_calls::{ToolCallRef, ToolCallResult, ToolCalls};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::usage::{array_of, bool_of, empty_usage, fetch_usage_json, unavailable, usage_failure};
use autopilot_worker_kit::{AdapterContext, AdapterResult, Env, WorkerHarness, WorkerPlugin};
use serde_json::{json, Value};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-dsh/definition.json");
const BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
const API_INSTANCE: &str = ":dsh-api";
const KEY_ROUTE: &str = "deepseek-official";
/// Authenticates through the desktop app's own sign-in.
const ACCOUNT_ROUTE: &str = "deepseek-account";

pub struct Dsh;

fn api_key() -> Option<String> {
    autopilot_worker_kit::env::var("DEEPSEEK_API_KEY")
}

#[async_trait]
impl WorkerHarness for Dsh {
    fn own_mcp_servers(&self) -> anyhow::Result<Servers> {
        own_servers(&[ambient_home().join(PATCH_FILE)])
    }

    async fn add_mcp_server(&self, _binary: &str, server: &RunMcpServer) -> anyhow::Result<()> {
        let file = ambient_home().join(PATCH_FILE);
        let text = with_server(&autopilot_mcp::read(&file)?, server)?;
        tokio::fs::create_dir_all(ambient_home()).await?;
        Ok(tokio::fs::write(&file, text).await?)
    }

    fn id(&self) -> &'static str {
        "dsh"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        run(ctx).await
    }

    async fn usage(&self, instance: &HarnessInstance) -> Option<anyhow::Result<HarnessUsage>> {
        if !instance.id.ends_with(API_INSTANCE) {
            return Some(Ok(unavailable("No usage source for this harness yet.")));
        }
        Some(Ok(probe_usage(None).await))
    }

    async fn credential_usage(&self, credential: &autopilot_worker_kit::harness::UsageCredential) -> Option<HarnessUsage> {
        (credential.kind == "deepseek_api_key").then_some(())?;
        Some(probe_usage(Some(credential.value.trim().to_owned())).await)
    }

    fn reads_credential_usage(&self) -> bool {
        true
    }

    async fn models(&self, _harness: &DetectedHarness, _config_path: Option<&Path>, probe: &dyn ModelProbe) -> Option<anyhow::Result<HarnessModelCatalog>> {
        Some(Ok(probe_models(probe).await))
    }

    fn ambient_instance(&self, runtime_id: &str) -> Option<HarnessInstance> {
        api_key()?;
        Some(HarnessInstance {
            id: format!("{runtime_id}:dsh{API_INSTANCE}"),
            harness_id: "dsh".into(),
            runtime_id: Some(runtime_id.to_owned()),
            name: "DeepSeek API".into(),
            account: None,
            config_path: None,
            profile_id: None,
            credential_status: None,
            credential_detail: None,
            usage_key: None,
            usage: unavailable("API-key balance not refreshed yet."),
        })
    }
}

pub fn plugin() -> WorkerPlugin {
    WorkerPlugin { id: "autopilot.harness-dsh", definitions: definitions_from_json(DEFINITION), harnesses: vec![Arc::new(Dsh)] }
}

pub fn parse_deepseek_balance(payload: &Value) -> HarnessUsage {
    let Some(root) = payload.as_object() else {
        return empty_usage("DeepSeek returned an empty balance response.", HarnessUsageStatus::Error);
    };
    let windows: Vec<HarnessUsageWindow> = array_of(root.get("balance_infos"))
        .iter()
        .filter(|row| row.is_object())
        .filter_map(|row| {
            let remaining = num(row.get("total_balance"))?;
            let currency = text(row.get("currency")).unwrap_or_else(|| "CNY".into());
            Some(HarnessUsageWindow {
                key: format!("balance-{currency}"),
                label: "API balance".into(),
                used_percent: None,
                resets_at: None,
                window_seconds: None,
                remaining: Some(remaining),
                limit: None,
                unit: Some(currency),
                unlimited: None,
            })
        })
        .collect();
    let detail = if windows.is_empty() {
        "No API balance is available for this key."
    } else if bool_of(root.get("is_available")) {
        "Pay-as-you-go balance."
    } else {
        "This API key is not currently available."
    };
    HarnessUsage {
        status: HarnessUsageStatus::Ok,
        allowance: if windows.is_empty() { HarnessAllowanceKind::Unknown } else { HarnessAllowanceKind::Total },
        subscription: Some("api".into()),
        plan: Some("DeepSeek API".into()),
        windows,
        stale: false,
        detail: Some(detail.into()),
        fetched_at: Some(autopilot_contracts::js::now_iso()),
    }
}

fn key_headers(key: &str) -> Vec<(String, String)> {
    vec![("Authorization".into(), format!("Bearer {key}")), ("Accept".into(), "application/json".into())]
}

async fn probe_usage(key: Option<String>) -> HarnessUsage {
    let Some(key) = key.or_else(api_key) else {
        return unavailable("DEEPSEEK_API_KEY is not set, so the API balance cannot be read.");
    };
    let result = fetch_usage_json(BALANCE_URL, &key_headers(&key)).await;
    if result.error.is_some() {
        return usage_failure("DeepSeek", &result);
    }
    parse_deepseek_balance(&result.body)
}

async fn probe_models(probe: &dyn ModelProbe) -> HarnessModelCatalog {
    let Some(key) = api_key() else {
        return empty_harness_model_catalog(
            Some("DeepSeek has no sign-in that exposes a model list. Set DEEPSEEK_API_KEY on the runtime, then retry."),
            None,
        );
    };
    let response = probe.fetch_json("https://api.deepseek.com/models", &key_headers(&key)).await;
    let models = parse_provider_models(&response.body);
    if response.error.is_none() && !models.is_empty() {
        return ok_catalog(models);
    }
    let (status, detail) = match response.error {
        Some(error) => (HarnessModelStatus::Error, format!("DeepSeek's model endpoint is unavailable ({error}). Retry.")),
        None => (HarnessModelStatus::Unavailable, "DeepSeek returned no models for this key.".to_owned()),
    };
    HarnessModelCatalog { status, models: Vec::new(), stale: false, checked_at: None, detail: Some(detail) }
}

/// An account's stored key can only authenticate the key route, so it wins over the saved setting.
pub fn dsh_route(saved: Option<&str>, using_vault: bool, has_api_key: bool) -> String {
    if using_vault {
        return KEY_ROUTE.into();
    }
    saved.map(str::to_owned).unwrap_or_else(|| if has_api_key { KEY_ROUTE } else { ACCOUNT_ROUTE }.into())
}

const ROUTE_ENTRY: &str = "agent-default-model";
const PATCH_FILE: &str = "cordis.patch.yml";
const MCP_CLIENT: &str = "@deepseek-ai/dsh-mcp-client";

/// The run's route, unless the user's own patch already takes it.
fn route_patch(home: &Path, profile: &str, provider: &str, effort: Option<&str>) -> Option<Value> {
    let own = std::fs::read_to_string(home.join("profiles").join(profile).join(PATCH_FILE)).unwrap_or_default();
    if own.contains(ROUTE_ENTRY) && own.contains(provider) {
        return None;
    }
    let config = json!({ "provider": provider, "model": "deepseek-flash", "reasoningEffort": effort.unwrap_or("high") });
    Some(json!({ "id": ROUTE_ENTRY, "name": "@deepseek-ai/dsh-agent-default-model", "config": config }))
}

fn collect_servers(rows: &Value, servers: &mut Servers) {
    for row in rows.as_array().into_iter().flatten() {
        collect_servers(&row["insert"], servers);
        let config = &row["config"];
        collect_servers(config, servers);
        if let (Some(id), Some(_)) = (row["id"].as_str(), config["serverName"].as_str()) {
            servers.insert(id.to_owned(), config.clone());
        }
    }
}

/// The MCP servers in the patches the user wrote, by the id of their entry.
fn own_servers(files: &[PathBuf]) -> anyhow::Result<Servers> {
    let mut servers = Servers::new();
    for file in files {
        let rows: serde_yaml::Value = serde_yaml::from_str(&autopilot_mcp::read(file)?).with_context(|| format!("{} is not YAML", file.display()))?;
        collect_servers(&serde_json::to_value(rows).unwrap_or_default(), &mut servers);
    }
    Ok(servers)
}

fn server_config(name: &str, server: &RunMcpServer) -> Value {
    match server.transport {
        ProjectMcpTransport::Stdio => json!({ "serverName": name, "transport": "stdio", "command": server.command, "args": server.args, "env": server.variables() }),
        ProjectMcpTransport::Http => json!({ "serverName": name, "transport": "streamable-http", "url": server.url, "headers": server.headers() }),
    }
}

fn new_server(server: &RunMcpServer) -> Value {
    json!({ "insert": [{ "id": server.key, "name": MCP_CLIENT, "config": server_config(&server.key, server) }] })
}

/// Replaces the user's entry for Autopilot, or adds one.
fn server_patch(server: &RunMcpServer, own: &Servers) -> Value {
    match own.get(&server.key) {
        Some(entry) => json!({ "id": server.key, "config": server_config(entry["serverName"].as_str().unwrap_or(autopilot_mcp::NAME), server) }),
        None => new_server(server),
    }
}

/// A row for each of the run's servers, which may have neither the id nor the name of one of the user's.
fn run_servers(ctx: &AdapterContext, tool_env: &Env, own: &Servers) -> Vec<Value> {
    let mut mcp = RunMcp::for_run(ctx, tool_env, own);
    let taken: Vec<String> = own.iter().flat_map(|(id, entry)| [Some(id.as_str()), entry["serverName"].as_str()]).flatten().map(str::to_owned).collect();
    mcp.keep_clear_of(&taken);
    mcp.all().map(|server| server_patch(server, own)).collect()
}

/// The user's patch for every profile with one more row; an empty list has to go, because a file holds one list.
fn with_server(text: &str, server: &RunMcpServer) -> anyhow::Result<String> {
    let rows = |text: &str| -> anyhow::Result<usize> { Ok(serde_yaml::from_str::<Option<Vec<serde_yaml::Value>>>(text)?.unwrap_or_default().len()) };
    let before = rows(text)?;
    let kept = if before == 0 { text.lines().filter(|line| line.trim() != "[]").collect::<Vec<_>>().join("\n") } else { text.trim_end().to_owned() };
    let gap = if kept.is_empty() { "" } else { "\n" };
    let added = format!("{kept}{gap}- insert: {}\n", new_server(server)["insert"]);
    anyhow::ensure!(rows(&added).ok() == Some(before + 1), "its patch is written in a way that cannot be added to");
    Ok(added)
}

fn ambient_home() -> PathBuf {
    autopilot_worker_kit::env::raw_var("DSH_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".dsh"))
}

pub(crate) struct Stream {
    pub last_text: String,
    pub last_error: String,
    pub tools: ToolCalls,
}

impl Stream {
    pub(crate) fn new(tools: ToolCalls) -> Self {
        Self { last_text: String::new(), last_error: String::new(), tools }
    }
}

/// The final `reason.kind` is authoritative: an error arrives with exit code 1 and well-formed stdout.
async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("dsh", "dsh");
    let profile = setting(ctx, "profile").unwrap_or_else(|| "headless".into());
    let permission_mode = sandbox_mode(ctx, "dsh", setting(ctx, "permissionMode")).await;
    if let Some(policy) = setting(ctx, "approvalPolicy").filter(|policy| policy != "never") {
        ctx.log(&format!("dsh: ignoring configured approval policy \"{policy}\"; approvals are decided by Autopilot"));
    }
    // A linked worktree's `.git` points outside the tree; without these roots `git fetch`/`merge` fail.
    let git_dirs = if permission_mode.as_deref() == Some("read-only") { Vec::new() } else { writable_git_dirs(&ctx.worktree).await };
    let mut args: Vec<String> = vec!["--profile".into(), profile.clone(), "--json".into()];
    let mut dirs: Vec<PathBuf> = vec![ctx.worktree.clone()];
    for dir in git_dirs {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for dir in dirs {
        args.extend(["--add-dir".into(), dir.display().to_string()]);
    }
    if let Some(session) = ctx.resume_session_id.as_ref() {
        args.extend(["--session-id".into(), session.clone()]);
    }
    if let Some(mode) = permission_mode.as_ref() {
        args.extend(["--permission-mode".into(), mode.clone()]);
    }
    args.extend(["--approval-policy".into(), "never".into()]);
    args.extend(extra_args(ctx));
    args.push(ctx.prompt.combined.clone());

    // DSH's credential service is bound to its own home, so it is isolated per run only when a key authenticates it.
    let using_vault = vault_credential(ctx);
    let has_api_key = using_vault || std::env::var("DEEPSEEK_API_KEY").is_ok_and(|key| !key.is_empty());
    let home = if has_api_key {
        session_home(ctx, "dsh-home").await?
    } else {
        ambient_home()
    };
    let provider = dsh_route(setting(ctx, "provider").as_deref(), using_vault, has_api_key);
    let tool_env = agent_tool_env(ctx).await?;
    let mut patch: Vec<Value> = route_patch(&home, &profile, &provider, setting(ctx, "effort").as_deref()).into_iter().collect();
    let own = own_servers(&[home.join("profiles").join(&profile).join(PATCH_FILE), home.join(PATCH_FILE)]).unwrap_or_default();
    patch.extend(run_servers(ctx, &tool_env, &own));
    if !patch.is_empty() {
        let file = session_home(ctx, "dsh-run").await?.join(PATCH_FILE);
        private_file::write(&file, Value::Array(patch).to_string().as_bytes())?;
        args.splice(2..2, ["--patch".into(), file.display().to_string()]);
    }
    if let Some(credential) = ctx.credential.as_ref() {
        ctx.progress(format!("Using the profile credential {}; running the isolated {provider} route.", credential.env_var));
    }
    let env = merged(merged(merged(process_env(), tool_env), credential_env(ctx, "dsh")), [
        ("DSH_HOME", home.display().to_string()),
        ("NO_COLOR", "1".into()),
    ]);

    ctx.step(format!("Starting DeepSeek Harness (profile {profile})"), 1, 3);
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
    if result.code != 0 {
        return Err(harness_exit(&result, "dsh", &stream.last_error));
    }
    finalize_run(ctx, &stream.last_text, stream.tools.count, "DeepSeek Harness finished without file changes.").await
}

pub(crate) fn handle_event(ctx: &AdapterContext, stream: &mut Stream, event: &Value) {
    let field = |key: &str| event.get(key).filter(|v| !v.is_null());
    match event.get("type").and_then(Value::as_str).unwrap_or_default() {
        "session" => {
            let session = str_of(field("sessionId"));
            if !session.is_empty() {
                report_session(ctx, &session);
            }
            ctx.progress(format!("DSH session {}", session.chars().take(18).collect::<String>()));
        }
        "status" => ctx.progress(format!("DSH {}", field("phase").map(|v| str_of(Some(v))).unwrap_or_else(|| "working".into()))),
        "thinking" => {
            let text = str_of(field("text"));
            if !text.trim().is_empty() {
                ctx.emit("agent.thinking", json!({ "text": text }));
            }
        }
        "text" => {
            let text = str_of(field("text"));
            if !text.trim().is_empty() {
                stream.last_text = text.clone();
                ctx.emit("agent.message", json!({ "text": text }));
            }
        }
        "tool_call" => {
            let call = ToolCallRef {
                call_id: event.get("callId").and_then(Value::as_str).map(str::to_owned),
                name: Some(field("tool").or(field("name")).map(|v| str_of(Some(v))).unwrap_or_else(|| "tool".into())),
                args: field("input").or(field("arguments")).cloned(),
            };
            stream.tools.started(ctx, call, None);
        }
        "tool_result" => {
            let call = ToolCallRef { call_id: event.get("callId").and_then(Value::as_str).map(str::to_owned), ..Default::default() };
            let status = field("status").map(|v| str_of(Some(v))).unwrap_or_else(|| "completed".into());
            let result = ToolCallResult {
                ok: Some(status != "error"),
                output: field("result").or(field("output")).cloned(),
                exit_code: field("exitCode").or(field("exit_code")).and_then(Value::as_f64),
                duration_ms: field("durationMs").or(field("duration_ms")).and_then(Value::as_f64),
                ..Default::default()
            };
            stream.tools.completed(ctx, call, result, None);
        }
        "final" => {
            if event.pointer("/reason/kind").and_then(Value::as_str) == Some("error") {
                stream.last_error = event.pointer("/reason/error/message").map(|v| str_of(Some(v))).unwrap_or_else(|| "run failed".into());
                ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
            } else if let Some(text) = event.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                // Streamed `text` events already carried the answer.
                let duplicate = text == stream.last_text;
                stream.last_text = text.to_owned();
                if !duplicate {
                    ctx.emit("agent.message", json!({ "text": text, "final": true }));
                }
            }
        }
        kind => {
            let text = field("text").or(field("content")).or(event.pointer("/message/text")).and_then(Value::as_str);
            if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                stream.last_text = text.to_owned();
                ctx.emit("agent.message", json!({ "text": text }));
            }
            if field("tool").is_some_and(|t| autopilot_contracts::js::truthy(Some(t))) || kind == "tool" {
                stream.tools.observe(ctx, event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_worker_kit::testing;

    fn replay(events: &[Value]) -> (Vec<Value>, usize) {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;
        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let ctx = autopilot_worker_kit::testing::context_with(std::path::Path::new("/repo"), sink.clone());
        let clock = Arc::new(AtomicU64::new(0));
        let reader = clock.clone();
        let mut stream = Stream::new(ToolCalls::with_clock(Box::new(move || reader.load(Ordering::SeqCst) as f64)));
        for (index, event) in events.iter().enumerate() {
            if index == 1 {
                clock.store(1_500, Ordering::SeqCst);
            }
            handle_event(&ctx, &mut stream, event);
        }
        let calls = sink.events.lock().unwrap().iter().filter(|(k, _)| k == "tool.call").map(|(_, p)| Value::Object(p.clone())).collect();
        (calls, stream.tools.count)
    }

    #[test]
    fn a_tool_call_and_its_result_are_two_events_under_one_call_id() {
        let (calls, count) = replay(&[
            json!({ "type": "tool_call", "callId": "call_1", "tool": "shell", "input": { "command": "ls" } }),
            json!({ "type": "tool_result", "callId": "call_1", "status": "completed", "result": "a\nb", "exitCode": 0 }),
            json!({ "type": "tool_call", "callId": "call_2", "tool": "read_file", "input": { "path": "a.rs", "offset": 10, "limit": 2 } }),
            json!({ "type": "tool_result", "callId": "call_2", "status": "error", "output": "no such file" }),
            json!({ "type": "tool_call", "callId": "call_3", "tool": "read_file", "input": { "path": "b.rs", "offset": 10, "limit": 2 } }),
            json!({ "type": "tool_result", "callId": "call_3", "result": "fn b() {\n}" }),
        ]);
        assert_eq!(calls[1], json!({ "name": "shell", "args": {}, "ok": true, "output": "a\nb", "phase": "completed", "callId": "call_1", "durationMs": 1500, "exitCode": 0 }));
        assert_eq!(calls[3], json!({ "name": "read_file", "args": {}, "ok": false, "output": "no such file", "phase": "completed", "callId": "call_2", "durationMs": 0 }));
        assert_eq!(calls[5]["range"], json!({ "start": 10, "end": 11 }));
        assert_eq!(count, 3);
    }

    #[test]
    fn an_unrecognised_tool_event_is_still_reported() {
        let (calls, _) = replay(&[json!({ "type": "tool", "tool": { "name": "grep", "input": { "pattern": "x" } }, "output": "hit", "status": "completed" })]);
        assert_eq!(calls, [json!({ "name": "grep", "args": { "pattern": "x" }, "ok": true, "output": "hit", "phase": "completed" })]);
    }

    #[test]
    fn a_stored_key_takes_the_key_route() {
        assert_eq!(dsh_route(Some("deepseek-account"), true, true), KEY_ROUTE);
        assert_eq!(dsh_route(Some("deepseek-account"), false, true), "deepseek-account");
        assert_eq!(dsh_route(None, false, true), KEY_ROUTE);
        assert_eq!(dsh_route(None, false, false), ACCOUNT_ROUTE);
    }

    #[test]
    fn the_balance_becomes_a_total_allowance_per_currency() {
        let usage = parse_deepseek_balance(&json!({
            "is_available": true,
            "balance_infos": [{ "currency": "USD", "total_balance": "12.30" }, { "currency": "CNY", "total_balance": 5 }]
        }));
        assert_eq!(usage.allowance, HarnessAllowanceKind::Total);
        assert_eq!(usage.windows.iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["balance-USD", "balance-CNY"]);
        assert_eq!(usage.windows[0].remaining, Some(12.3));
        assert_eq!(usage.detail.as_deref(), Some("Pay-as-you-go balance."));
        let empty = parse_deepseek_balance(&json!({ "balance_infos": [] }));
        assert_eq!(empty.allowance, HarnessAllowanceKind::Unknown);
    }

    fn servers_in(text: &str) -> Servers {
        let mut servers = Servers::new();
        collect_servers(&serde_json::to_value(serde_yaml::from_str::<serde_yaml::Value>(text).unwrap()).unwrap(), &mut servers);
        servers
    }

    #[test]
    fn the_run_replaces_the_users_entry_for_autopilot_or_adds_one() {
        let ap = |key: &str| autopilot_mcp::server(key.into(), Path::new("/run/bin/ap"));
        let own = servers_in("- insert:\n    - id: tools\n      name: '@deepseek-ai/dsh-mcp-client'\n      config: { serverName: mine, transport: stdio, command: ap, args: [mcp] }\n");
        assert_eq!(autopilot_mcp::own(&own).unwrap().name, "tools");
        assert_eq!(server_patch(&ap("tools"), &own), json!({ "id": "tools", "config": { "serverName": "mine", "transport": "stdio", "command": "/run/bin/ap", "args": ["mcp"], "env": {} } }));
        assert_eq!(server_patch(&ap("autopilot"), &Servers::new())["insert"][0]["config"]["serverName"], "autopilot");
    }

    #[test]
    fn a_projects_servers_stand_beside_the_users_by_id_and_by_name() {
        let own = servers_in("- insert:\n    - id: notes\n      name: '@deepseek-ai/dsh-mcp-client'\n      config: { serverName: tracker, transport: stdio, command: mine }\n");
        let mut ctx = testing::context(Path::new("/repo"));
        ctx.mcp = Some(testing::project_servers());
        let added: Vec<Value> = run_servers(&ctx, &testing::run_tools(), &own).iter().map(|row| row["insert"][0].clone()).collect();
        assert_eq!(added.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["notes-2", "tracker-2", "autopilot"]);
        assert_eq!(added[0]["config"], json!({ "serverName": "notes-2", "transport": "stdio", "command": "npx", "args": ["notes"], "env": { "NOTES_KEY": "key-1" } }));
        let headers = json!({ "Authorization": "Bearer token-1" });
        assert_eq!(added[1]["config"], json!({ "serverName": "tracker-2", "transport": "streamable-http", "url": "https://tracker.example/mcp", "headers": headers }));
    }

    #[test]
    fn the_users_patch_keeps_its_rows_and_comments() {
        let ap = autopilot_mcp::server("autopilot".into(), Path::new("/my dir/ap"));
        for mine in ["", "# mine\n", "# mine\n[]\n", "# mine\n- id: other\n  config: { a: !!js 1 + 1 }"] {
            let added = with_server(mine, &ap).unwrap();
            assert!(added.starts_with(mine.trim_end().trim_end_matches("[]")), "{added}");
            assert_eq!(autopilot_mcp::own(&servers_in(&added)).unwrap().name, "autopilot", "{added}");
        }
        assert!(with_server("[{ id: other }]", &ap).is_err());
    }
}
