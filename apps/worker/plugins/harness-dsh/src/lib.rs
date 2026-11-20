//! DeepSeek Harness (`dsh`) on the worker: `dsh headless --json`, the API
//! key's balance and model list.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use autopilot_contracts::harness::{
    empty_harness_model_catalog, DetectedHarness, HarnessAllowanceKind, HarnessInstance, HarnessModelCatalog, HarnessModelStatus, HarnessUsage,
    HarnessUsageStatus, HarnessUsageWindow,
};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::{finalize_run, writable_git_dirs};
use autopilot_worker_kit::harness::definitions_from_json;
use autopilot_worker_kit::homes::session_home;
use autopilot_worker_kit::json::{num, str_of, text};
use autopilot_worker_kit::models::{ok_catalog, parse_provider_models, ModelProbe};
use autopilot_worker_kit::openshell::openshell_enabled;
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::run::{credential_env, extra_args, harness_exit, run_harness, setting, vault_credential, HarnessRun};
use autopilot_worker_kit::sandbox::unconfined_fallback;
use autopilot_worker_kit::tool_calls::{ToolCallRef, ToolCallResult, ToolCalls};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::usage::{array_of, bool_of, empty_usage, fetch_usage_json, unavailable, usage_error};
use autopilot_worker_kit::{AdapterContext, AdapterResult, WorkerHarness, WorkerPlugin};
use serde_json::{json, Value};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-dsh/definition.json");
const BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
/// The instance id suffix for the API-key identity this harness adds.
const API_INSTANCE: &str = ":dsh-api";
/// The route that authenticates with an API key.
const KEY_ROUTE: &str = "deepseek-official";
/// The route that authenticates through the desktop app's own sign-in.
const ACCOUNT_ROUTE: &str = "deepseek-account";

pub struct Dsh;

fn api_key() -> Option<String> {
    autopilot_worker_kit::env::var("DEEPSEEK_API_KEY")
}

#[async_trait]
impl WorkerHarness for Dsh {
    fn id(&self) -> &'static str {
        "dsh"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        run(ctx).await
    }

    async fn usage(&self, instance: &HarnessInstance) -> Option<anyhow::Result<HarnessUsage>> {
        // Only the API-key identity has a balance to read.
        if !instance.id.ends_with(API_INSTANCE) {
            return Some(Ok(unavailable("No usage source for this harness yet.")));
        }
        Some(Ok(probe_usage(None).await))
    }

    /// A configured account's DeepSeek key has the same balance to read.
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
        // With no config directory, an API key in the environment is the identity.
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

/// The plugin `autopilot.harness-dsh`.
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
        let mut usage = empty_usage(&usage_error("DeepSeek", &result), HarnessUsageStatus::Error);
        usage.fetched_at = Some(autopilot_contracts::js::now_iso());
        return usage;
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

/// Which DSH route a run takes. An account's stored key can only authenticate
/// the key route, so it wins over the saved setting; without a stored key the
/// setting decides, and an unset one follows whether the machine has a key.
pub fn dsh_route(saved: Option<&str>, using_vault: bool, has_api_key: bool) -> String {
    if using_vault {
        return KEY_ROUTE.into();
    }
    saved.map(str::to_owned).unwrap_or_else(|| if has_api_key { KEY_ROUTE } else { ACCOUNT_ROUTE }.into())
}

/// Make the headless profile use the configured model route through DSH's
/// patch layer, writing it once and saying so.
async fn ensure_route(home: &Path, profile: &str, provider: &str, effort: Option<&str>, ctx: &AdapterContext) -> anyhow::Result<()> {
    let dir = home.join("profiles").join(profile);
    let patch_path = dir.join("cordis.patch.yml");
    let write = async {
        tokio::fs::create_dir_all(&dir).await?;
        let existing = tokio::fs::read_to_string(&patch_path).await.unwrap_or_else(|_| "[]\n".into());
        if existing.contains("agent-default-model") && existing.contains(provider) {
            return Ok(false);
        }
        let patch = [
            "- id: agent-default-model".to_owned(),
            "  name: \"@deepseek-ai/dsh-agent-default-model\"".to_owned(),
            "  config:".to_owned(),
            format!("    provider: {provider}"),
            "    model: deepseek-flash".to_owned(),
            format!("    reasoningEffort: {}", effort.unwrap_or("high")),
            String::new(),
        ]
        .join("\n");
        tokio::fs::write(&patch_path, patch).await?;
        Ok::<bool, std::io::Error>(true)
    };
    match write.await {
        Ok(true) => {
            ctx.log(&format!("dsh: routed {profile} profile to {provider}"));
            Ok(())
        }
        Ok(false) => Ok(()),
        // A read-only home is fatal for DSH anyway; say so rather than run the wrong route.
        Err(err) => anyhow::bail!("DSH_HOME ({}) is not writable — DSH needs to own its home: {err}", home.display()),
    }
}

/// What `dsh headless --json` gathered for the run.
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

/// DSH's stream is session-scoped: `session`, `status`, `final`. The final
/// `reason.kind` is the authoritative outcome — an error reason arrives with
/// exit code 1 and stdout that still looks well-formed.
async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("dsh", "dsh");
    let profile = setting(ctx, "profile").unwrap_or_else(|| "headless".into());
    // A configured mode is a request: a host that cannot start a sandbox
    // backend makes DSH refuse every shell command, so pick one it can honour.
    let permission_mode = match (openshell_enabled(ctx), setting(ctx, "permissionMode")) {
        (true, _) => Some("danger-full-access".to_owned()),
        (false, Some(mode)) => Some(mode),
        (false, None) => unconfined_fallback(ctx, "dsh").await.then(|| "danger-full-access".to_owned()),
    };
    if let Some(policy) = setting(ctx, "approvalPolicy").filter(|policy| policy != "never") {
        ctx.log(&format!("dsh: ignoring configured approval policy \"{policy}\"; approvals are decided by Autopilot"));
    }
    // A linked worktree's `.git` points at metadata outside the tree; without
    // these roots `git fetch`/`merge` fail on exactly the conflict-fix runs.
    let git_dirs =
        if openshell_enabled(ctx) || permission_mode.as_deref() == Some("read-only") { Vec::new() } else { writable_git_dirs(&ctx.worktree).await };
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
    // The platform has already approved this run; DSH must never stop to ask.
    args.extend(["--approval-policy".into(), "never".into()]);
    args.extend(extra_args(ctx));
    args.push(ctx.prompt.combined.clone());

    // DSH's credential service is bound to its own home, so it is not isolated
    // per run unless a key authenticates it: with a key (vault or ambient) a
    // per-run home in the workstream's git dir; without one the app's home.
    let using_vault = vault_credential(ctx);
    let has_api_key = using_vault || std::env::var("DEEPSEEK_API_KEY").is_ok_and(|key| !key.is_empty());
    let home = if has_api_key {
        session_home(ctx, "dsh-home").await?
    } else {
        autopilot_worker_kit::env::raw_var("DSH_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".dsh"))
    };
    let provider = dsh_route(setting(ctx, "provider").as_deref(), using_vault, has_api_key);
    ensure_route(&home, &profile, &provider, setting(ctx, "effort").as_deref(), ctx).await?;
    if let Some(credential) = ctx.credential.as_ref() {
        ctx.progress(format!("Using the profile credential {}; running the isolated {provider} route.", credential.env_var));
    }
    let env = merged(merged(merged(process_env(), agent_tool_env(ctx).await?), credential_env(ctx, "dsh")), [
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
                ctx.emit("session.started", json!({ "sessionId": session, "resumable": true, "resumed": ctx.resume_session_id.is_some() }));
            }
            ctx.progress(format!("DSH session {}", session.chars().take(18).collect::<String>()));
        }
        "status" => ctx.progress(format!("DSH {}", field("phase").map(|v| str_of(Some(v))).unwrap_or_else(|| "working".into()))),
        "thinking" => {
            // Committed model reasoning; never rendered as the answer.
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
                // Streamed `text` events already carried the answer; only emit
                // the terminal one when it adds something.
                let duplicate = text == stream.last_text;
                stream.last_text = text.to_owned();
                if !duplicate {
                    ctx.emit("agent.message", json!({ "text": text, "final": true }));
                }
            }
        }
        kind => {
            // Extract structurally so a shape change degrades gracefully.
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
}
