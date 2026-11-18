//! Claude Code's account, plan usage and model list.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use autopilot_contracts::harness::{
    empty_harness_model_catalog, DetectedHarness, HarnessInstance, HarnessModel, HarnessModelCatalog, HarnessModelStatus, HarnessUsage,
    HarnessUsageStatus, HarnessUsageWindow,
};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::env::process_env;
use autopilot_worker_kit::json::{num, read_json_file, text};
use autopilot_worker_kit::models::{dedupe, from_id, model_id, ok_catalog, parse_provider_models, ModelProbe};
use autopilot_worker_kit::paths::{home_dir, same_path};
use autopilot_worker_kit::usage::{allowance_of, bool_of, empty_usage, fetch_usage_json, percent, percent_window, unavailable, usage_error};
use autopilot_worker_kit::Env;
use regex::Regex;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::credentials::{ambient_config_dir, app_state_file, config_dir, config_env, read_oauth, ClaudeOAuth};

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// Claude Code's own model-option endpoint, not the public `/v1/models`.
const BOOTSTRAP_URL: &str = "https://api.anthropic.com/api/claude_cli/bootstrap";
const MODELS_URL: &str = "https://api.anthropic.com/v1/models?limit=100";
/// Claude Code loads its settings before it answers.
const CLI_TIMEOUT: Duration = Duration::from_secs(20);

pub fn claude_plan(subscription: Option<&str>, tier: Option<&str>) -> Option<String> {
    let value = subscription.unwrap_or_default().to_lowercase();
    for (needle, plan) in [("max", "Claude Max"), ("pro", "Claude Pro"), ("team", "Claude Team"), ("enterprise", "Claude Enterprise")] {
        if value.contains(needle) {
            return Some(plan.to_owned());
        }
    }
    if !value.is_empty() {
        let mut chars = value.chars();
        let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
        return Some(format!("Claude {first}{}", chars.as_str()));
    }
    tier.map(|tier| format!("Claude {tier}"))
}

/// The signed-in email (or organisation) of a config directory. A variant
/// must not inherit the default's `~/.claude.json`.
pub async fn account(dir: &Path) -> Option<String> {
    let mut candidates = vec![dir.join(".claude.json"), PathBuf::from(format!("{}.json", dir.display()))];
    if same_path(&dir.display().to_string(), &home_dir().join(".claude").display().to_string()) {
        let beside = home_dir().join(".claude.json");
        if !candidates.contains(&beside) {
            candidates.push(beside);
        }
    }
    for file in candidates {
        let root = read_json_file(&file).await;
        let account = root.as_ref().and_then(|root| root.get("oauthAccount"));
        let field = |key: &str| text(account.and_then(|a| a.get(key)));
        if let Some(email) = field("emailAddress").or_else(|| field("email")) {
            return Some(email);
        }
        if let Some(organization) = field("organizationName") {
            return Some(organization);
        }
    }
    None
}

pub fn parse_claude_usage(payload: &Value, subscription: Option<&str>, tier: Option<&str>) -> HarnessUsage {
    let Some(root) = payload.as_object() else {
        return empty_usage("Claude's usage endpoint returned an empty response.", HarnessUsageStatus::Error);
    };
    let known = [
        ("five_hour", "5-hour window", 18000.0),
        ("seven_day", "Weekly", 604800.0),
        ("seven_day_oauth_apps", "Weekly · OAuth apps", 604800.0),
        ("seven_day_opus", "Weekly · Opus", 604800.0),
        ("seven_day_sonnet", "Weekly · Sonnet", 604800.0),
        ("seven_day_cowork", "Weekly · Cowork", 604800.0),
    ];
    let mut windows: Vec<HarnessUsageWindow> =
        known.iter().filter_map(|(key, label, seconds)| percent_window(key, label, root.get(*key), Some(*seconds))).collect();
    if let Some(extra) = root.get("extra_usage").filter(|extra| extra.is_object()) {
        if bool_of(extra.get("is_enabled")) || bool_of(extra.get("enabled")) {
            let limit = num(extra.get("monthly_limit"));
            let used = num(extra.get("used_credits"));
            let utilization = percent(extra.get("utilization"));
            if limit.is_some() || used.is_some() || utilization.is_some() {
                windows.push(HarnessUsageWindow {
                    key: "extra_usage".into(),
                    label: "Extra usage".into(),
                    used_percent: utilization,
                    resets_at: None,
                    window_seconds: None,
                    remaining: limit.zip(used).map(|(limit, used)| (((limit - used) * 100.0).round() / 100.0).max(0.0)),
                    limit,
                    unit: Some(text(extra.get("currency")).unwrap_or_else(|| "USD".into())),
                    unlimited: None,
                });
            }
        }
    }
    HarnessUsage {
        status: HarnessUsageStatus::Ok,
        allowance: allowance_of(&windows),
        subscription: subscription.map(str::to_owned),
        plan: claude_plan(subscription, tier),
        detail: windows.is_empty().then(|| "The provider returned no active usage windows.".to_owned()),
        windows,
        stale: false,
        fetched_at: Some(autopilot_contracts::js::now_iso()),
    }
}

/// An empty reading that still names the account's plan.
fn with_plan(mut usage: HarnessUsage, credentials: &ClaudeOAuth) -> HarnessUsage {
    usage.subscription = credentials.subscription_type.clone();
    usage.plan = claude_plan(credentials.subscription_type.as_deref(), credentials.rate_limit_tier.as_deref());
    usage.fetched_at = Some(autopilot_contracts::js::now_iso());
    usage
}

pub async fn usage(instance: &HarnessInstance) -> HarnessUsage {
    let dir = instance.config_path.as_ref().map(PathBuf::from).unwrap_or_else(ambient_config_dir);
    let Some(credentials) = read_oauth(&dir).await else {
        return unavailable("No Claude sign-in found — run `claude /login` to enable usage.");
    };
    if credentials.expires_at.is_some_and(|at| at > 0.0 && at < autopilot_contracts::js::now_ms()) {
        // Claude Code renews the access token itself on its next request.
        return if credentials.refreshable {
            with_plan(unavailable("Usage resumes after Claude's next run renews its access token."), &credentials)
        } else {
            with_plan(empty_usage("Claude sign-in has expired — run `claude /login` to restore usage.", HarnessUsageStatus::Error), &credentials)
        };
    }
    let result = fetch_claude_usage(&credentials.access_token).await;
    if result.error.is_some() {
        return with_plan(empty_usage(&usage_error("Claude", &result), HarnessUsageStatus::Error), &credentials);
    }
    parse_claude_usage(&result.body, credentials.subscription_type.as_deref(), credentials.rate_limit_tier.as_deref())
}

fn oauth_headers(access_token: &str) -> Vec<(String, String)> {
    vec![
        ("Authorization".to_owned(), format!("Bearer {access_token}")),
        ("anthropic-beta".to_owned(), "oauth-2025-04-20".to_owned()),
        ("anthropic-version".to_owned(), "2023-06-01".to_owned()),
    ]
}

async fn fetch_claude_usage(access_token: &str) -> autopilot_worker_kit::http::FetchJsonResult {
    let mut headers = oauth_headers(access_token);
    headers.push(("Accept".to_owned(), "application/json".to_owned()));
    fetch_usage_json(USAGE_URL, &headers).await
}

const MESSAGES_URL: &str = "https://api.anthropic.com/v1/messages";
/// The cheapest model a subscription token may call, for the rate-limit header probe.
const HEADER_PROBE_MODEL: &str = "claude-haiku-4-5";
/// The credential kind of a `claude setup-token` token (see the definition).
const OAUTH_TOKEN_KIND: &str = "claude_code_oauth_token";

/// One unified rate-limit window from the `anthropic-ratelimit-unified-<claim>-*` headers.
fn header_window(headers: &reqwest::header::HeaderMap, claim: &str, key: &str, label: &str, seconds: f64) -> Option<HarnessUsageWindow> {
    let get = |suffix: &str| headers.get(format!("anthropic-ratelimit-unified-{claim}-{suffix}")).and_then(|v| v.to_str().ok()).map(|v| Value::String(v.to_owned()));
    let raw = num(get("utilization").as_ref())?;
    Some(HarnessUsageWindow {
        key: key.to_owned(),
        label: label.to_owned(),
        // The header is a fraction of the window.
        used_percent: percent(Some(&json!(raw * 100.0))),
        resets_at: autopilot_worker_kit::usage::iso(get("reset").as_ref()),
        window_seconds: Some(seconds),
        remaining: None,
        limit: None,
        unit: None,
        unlimited: None,
    })
}

/// The plan's windows as the API reports them on every subscription request.
pub fn parse_claude_rate_limit_headers(headers: &reqwest::header::HeaderMap) -> Option<HarnessUsage> {
    let windows: Vec<HarnessUsageWindow> = [
        header_window(headers, "5h", "five_hour", "5-hour window", 18000.0),
        header_window(headers, "7d", "seven_day", "Weekly", 604800.0),
    ]
    .into_iter()
    .flatten()
    .collect();
    if windows.is_empty() {
        return None;
    }
    Some(HarnessUsage {
        status: HarnessUsageStatus::Ok,
        allowance: allowance_of(&windows),
        subscription: None,
        plan: None,
        windows,
        stale: false,
        detail: None,
        fetched_at: Some(autopilot_contracts::js::now_iso()),
    })
}

/// A `claude setup-token` token may only make inference requests, so the
/// usage endpoint can refuse it. Every subscription request reports the
/// plan's windows in its headers, so a one-token request reads them instead.
async fn probe_rate_limits(access_token: &str) -> Option<HarnessUsage> {
    let body = json!({
        "model": HEADER_PROBE_MODEL,
        "max_tokens": 1,
        "system": "You are Claude Code, Anthropic's official CLI for Claude.",
        "messages": [{ "role": "user", "content": "." }],
    });
    let result = autopilot_worker_kit::usage::post_for_headers(MESSAGES_URL, &oauth_headers(access_token), &body).await;
    result.headers.as_ref().and_then(parse_claude_rate_limit_headers)
}

/// The allowance of a configured account's `claude setup-token` token.
pub async fn credential_usage(credential: &autopilot_worker_kit::harness::UsageCredential) -> Option<HarnessUsage> {
    if credential.kind != OAUTH_TOKEN_KIND {
        return None;
    }
    let result = fetch_claude_usage(&credential.value).await;
    if result.error.is_none() {
        return Some(parse_claude_usage(&result.body, None, None));
    }
    if matches!(result.status, 401 | 403) {
        if let Some(from_headers) = probe_rate_limits(&credential.value).await {
            return Some(from_headers);
        }
    }
    let mut usage = empty_usage(&usage_error("Claude", &result), HarnessUsageStatus::Error);
    usage.fetched_at = Some(autopilot_contracts::js::now_iso());
    Some(usage)
}

/// A model's name with its version. An older Claude Code names only the
/// family ("Opus") and keeps the version in the description or the resolved
/// model id (`claude-haiku-4-5-20251001`).
pub fn claude_model_label(label: &str, description: Option<&str>, resolved_model: Option<&str>) -> String {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(\.\d+)*").unwrap());
    static RESOLVED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^claude-([a-z]+)((?:-\d{1,2})+)(?:-\d{8})?$").unwrap());
    if label.chars().any(|ch| ch.is_ascii_digit()) {
        return label.to_owned();
    }
    if let Some(rest) = description.and_then(|d| d.strip_prefix(&format!("{label} "))) {
        if let Some(version) = VERSION.find(rest) {
            return format!("{label} {}", version.as_str());
        }
    }
    if let Some(caps) = resolved_model.and_then(|model| RESOLVED.captures(model)) {
        if caps[1] == label.to_lowercase() {
            let mut family = caps[1].to_owned();
            family[..1].make_ascii_uppercase();
            return format!("{family} {}", caps[2][1..].replace('-', "."));
        }
    }
    label.to_owned()
}

/// The models Claude Code itself offers the signed-in account, from its
/// `initialize` answer. `default` is the account's configured model, which
/// the picker already offers as the harness default.
pub fn parse_cli_models(payload: &Value) -> Vec<HarnessModel> {
    let rows = payload.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut models = Vec::new();
    for entry in rows.iter().filter(|row| row.is_object()) {
        let Some(id) = model_id(entry.get("value")).filter(|id| id != "default") else { continue };
        let description = model_id(entry.get("description"));
        let label = claude_model_label(
            &model_id(entry.get("displayName")).unwrap_or_else(|| id.clone()),
            description.as_deref(),
            model_id(entry.get("resolvedModel")).as_deref(),
        );
        let mut model = from_id(&id, Some(&label));
        if let Some(description) = description {
            model.description = Some(Some(description));
        }
        models.push(model);
    }
    dedupe(models)
}

/// Claude Code caches extra model options in its app-state file.
pub fn parse_cached_models(payload: &Value) -> Vec<HarnessModel> {
    let mut models = Vec::new();
    for key in ["additionalModelOptionsCache", "modelAccessCache"] {
        for row in payload.get(key).and_then(Value::as_array).into_iter().flatten() {
            if row.is_string() {
                if let Some(id) = model_id(Some(row)) {
                    models.push(from_id(&id, None));
                }
                continue;
            }
            if !row.is_object() {
                continue;
            }
            let first = |keys: &[&str]| keys.iter().find_map(|key| row.get(*key).filter(|v| !v.is_null()));
            let Some(id) = model_id(first(&["value", "id", "model"])) else { continue };
            let description = model_id(row.get("description"));
            let label = model_id(first(&["label", "display_name", "displayName"]))
                .map(|label| claude_model_label(&label, description.as_deref(), Some(&id)))
                .unwrap_or_else(|| id.clone());
            let mut model = from_id(&id, Some(&label));
            if let Some(description) = description {
                model.description = Some(Some(description));
            }
            models.push(model);
        }
    }
    dedupe(models)
}

/// What the model probe reads beyond the shared probe: Claude's own CLI and
/// its stored sign-in. Tests replace both.
#[async_trait]
pub trait ClaudeSources: Send + Sync {
    async fn cli_models(&self, binary: &str, env: &Env) -> Option<Value>;
    async fn oauth(&self, dir: &Path) -> Option<ClaudeOAuth>;
}

pub struct LiveClaude;

#[async_trait]
impl ClaudeSources for LiveClaude {
    async fn cli_models(&self, binary: &str, env: &Env) -> Option<Value> {
        ask_cli_models(binary, env).await
    }

    async fn oauth(&self, dir: &Path) -> Option<ClaudeOAuth> {
        read_oauth(dir).await
    }
}

/// Ask Claude Code which models it offers, the way its own SDK does: start it
/// in stream mode and send an `initialize` control request. No prompt is
/// sent, so nothing is spent. `None` when it does not answer.
pub async fn ask_cli_models(binary: &str, env: &Env) -> Option<Value> {
    let mut child = tokio::process::Command::new(binary)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        // A scratch directory: no project's settings or hooks for an account question.
        .current_dir(std::env::temp_dir())
        .env_clear()
        .envs(env)
        .env("NO_COLOR", "1")
        .env("CI", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let request = json!({ "type": "control_request", "request_id": "models", "request": { "subtype": "initialize" } });
    stdin.write_all(format!("{request}\n").as_bytes()).await.ok()?;
    let mut lines = BufReader::new(child.stdout.take()?).lines();
    let answer = tokio::time::timeout(CLI_TIMEOUT, async {
        while let Ok(Some(line)) = lines.next_line().await {
            if !line.contains("\"control_response\"") {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                return value.pointer("/response/response").cloned();
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    let _ = child.start_kill();
    drop(stdin);
    answer
}

fn catalog(status: HarnessModelStatus, models: Vec<HarnessModel>, stale: bool, detail: &str) -> HarnessModelCatalog {
    HarnessModelCatalog { status, models, stale, checked_at: None, detail: Some(detail.to_owned()) }
}

pub async fn models(harness: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe, sources: &dyn ClaudeSources) -> HarnessModelCatalog {
    let dir = config_path.map(config_dir).unwrap_or_else(ambient_config_dir);
    // Claude Code is the authority on what it offers this account; the
    // endpoint below returns only additional options, so it is the fallback.
    let mut env = process_env();
    if config_path.is_some() {
        env.insert("CLAUDE_CONFIG_DIR".into(), dir.display().to_string());
        env.extend(config_env(&dir));
    }
    let binary = harness_binary(&harness.id, harness.path.as_deref().unwrap_or(&harness.id));
    let reported = sources.cli_models(&binary, &env).await.map(|payload| parse_cli_models(&payload)).unwrap_or_default();
    if !reported.is_empty() {
        return ok_catalog(reported);
    }
    // The default directory keeps its app state beside it, variants inside.
    let cached = probe.read_json(&app_state_file(&dir)).await.map(|payload| parse_cached_models(&payload)).unwrap_or_default();
    let api_key = autopilot_worker_kit::env::var("ANTHROPIC_API_KEY");
    let access_token = sources.oauth(&dir).await.map(|oauth| oauth.access_token);
    if access_token.is_none() && api_key.is_none() {
        if cached.is_empty() {
            return empty_harness_model_catalog(
                Some("Claude is not signed in, so its model list cannot be read. Sign in with `claude /login`, then retry."),
                None,
            );
        }
        return catalog(HarnessModelStatus::Ok, cached, true, "Read from Claude's local model cache; refresh after signing in for the live list.");
    }

    let mut headers = vec![
        ("Accept".to_owned(), "application/json".to_owned()),
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("User-Agent".to_owned(), format!("claude-code/{}", harness.version.as_deref().unwrap_or("unknown"))),
    ];
    if let Some(token) = access_token.as_ref() {
        headers.push(("Authorization".into(), format!("Bearer {token}")));
        headers.push(("anthropic-beta".into(), "oauth-2025-04-20".into()));
    } else if let Some(key) = api_key.as_ref() {
        headers.push(("x-api-key".into(), key.clone()));
    }
    // The public `/v1/models` API rejects a subscription's OAuth token.
    let mut response = probe.fetch_json(BOOTSTRAP_URL, &headers).await;
    let mut models = parse_provider_models(&response.body);
    if response.error.is_some() && api_key.is_some() && access_token.is_none() {
        response = probe.fetch_json(MODELS_URL, &headers).await;
        models = parse_provider_models(&response.body);
    }
    if response.error.is_none() && !models.is_empty() {
        return ok_catalog(models);
    }
    if !cached.is_empty() {
        return catalog(
            HarnessModelStatus::Unavailable,
            cached,
            true,
            &format!(
                "Claude's model list could not be refreshed ({}). Showing the last known list, which may be stale.",
                response.error.as_deref().unwrap_or("no models returned")
            ),
        );
    }
    match response.error {
        Some(error) => catalog(
            HarnessModelStatus::Error,
            Vec::new(),
            false,
            &format!("Claude's model list is unavailable ({error}). Run any Claude Code session to refresh the sign-in, then retry."),
        ),
        None => catalog(HarnessModelStatus::Unavailable, Vec::new(), false, "Claude returned no models for this sign-in."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::harness::HarnessStatus;
    use autopilot_worker_kit::http::FetchJsonResult;
    use autopilot_worker_kit::models::CommandResult;
    use std::sync::Mutex;

    struct Probe {
        app_state: Option<Value>,
        bootstrap: FetchJsonResult,
        urls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ModelProbe for Probe {
        async fn run(&self, _: &str, _: &[String], _: &Env) -> CommandResult {
            CommandResult::default()
        }
        async fn fetch_json(&self, url: &str, _: &[(String, String)]) -> FetchJsonResult {
            self.urls.lock().unwrap().push(url.to_owned());
            self.bootstrap.clone()
        }
        async fn read_json(&self, _: &Path) -> Option<Value> {
            self.app_state.clone()
        }
    }

    struct Sources {
        cli: Option<Value>,
        token: Option<&'static str>,
    }

    #[async_trait]
    impl ClaudeSources for Sources {
        async fn cli_models(&self, _: &str, _: &Env) -> Option<Value> {
            self.cli.clone()
        }
        async fn oauth(&self, _: &Path) -> Option<ClaudeOAuth> {
            self.token.map(|token| ClaudeOAuth {
                access_token: token.into(),
                refreshable: true,
                subscription_type: None,
                rate_limit_tier: None,
                expires_at: None,
            })
        }
    }

    fn harness() -> DetectedHarness {
        DetectedHarness {
            id: "claude".into(),
            name: "Claude Code".into(),
            installed: true,
            status: HarnessStatus::Ready,
            path: Some("/bin/claude".into()),
            others: Vec::new(),
            version: Some("2.0.0".into()),
            adapter: Some("claude".into()),
            detail: "v2.0.0".into(),
            homepage: String::new(),
            checked_at: String::new(),
            models: None,
        }
    }

    fn ok(body: Value) -> FetchJsonResult {
        FetchJsonResult { status: 200, body, retry_after: None, error: None }
    }

    #[test]
    fn rate_limit_headers_become_the_plan_windows() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("anthropic-ratelimit-unified-5h-utilization", "0.42".parse().unwrap());
        headers.insert("anthropic-ratelimit-unified-5h-reset", "1800000000".parse().unwrap());
        headers.insert("anthropic-ratelimit-unified-7d-utilization", "0.1".parse().unwrap());
        let usage = parse_claude_rate_limit_headers(&headers).unwrap();
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].used_percent, Some(42.0));
        assert_eq!(usage.windows[0].resets_at.as_deref(), Some("2027-01-15T08:00:00.000Z"));
        assert!(parse_claude_rate_limit_headers(&reqwest::header::HeaderMap::new()).is_none());
    }

    #[test]
    fn model_labels_carry_their_version() {
        assert_eq!(claude_model_label("Opus 5.5", Some("For complex work"), Some("claude-opus-5-5")), "Opus 5.5");
        assert_eq!(claude_model_label("Sonnet (1M context)", Some("Sonnet 4.6 with a long context"), None), "Sonnet (1M context)");
        assert_eq!(claude_model_label("Opus", Some("Opus 4.7 · Most capable"), Some("claude-opus-5-5")), "Opus 4.7");
        assert_eq!(claude_model_label("Haiku", Some("Haiku 4 for quick answers"), None), "Haiku 4");
        assert_eq!(claude_model_label("Opus", Some("Most capable"), Some("claude-opus-5-5")), "Opus 5.5");
        assert_eq!(claude_model_label("Haiku", None, Some("claude-haiku-4-5-20251001")), "Haiku 4.5");
        assert_eq!(claude_model_label("opus", None, Some("claude-opus-5-5")), "Opus 5.5");
        assert_eq!(claude_model_label("Opus", Some("Opusculum"), Some("claude-opus-5")), "Opus 5");
        assert_eq!(claude_model_label("Opus", None, None), "Opus");
        assert_eq!(claude_model_label("Opus", None, Some("claude-3-5-sonnet-20241022")), "Opus");
        assert_eq!(claude_model_label("Best", None, Some("claude-opus-5-5")), "Best");
        let models = parse_cli_models(&json!({ "models": [
            { "value": "default", "resolvedModel": "claude-opus-4-7", "displayName": "Default (recommended)" },
            { "value": "opus", "resolvedModel": "claude-opus-4-7", "displayName": "Opus", "description": "Opus 4.7 · Most capable for complex work" },
            { "value": "sonnet", "resolvedModel": "claude-sonnet-4-6", "displayName": "Sonnet", "description": "Best for everyday tasks" },
            { "value": "haiku", "resolvedModel": "claude-haiku-4-5-20251001" }
        ] }));
        let labels: Vec<&str> = models.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["Opus 4.7", "Sonnet 4.6", "Haiku 4.5"]);
    }

    #[test]
    fn usage_maps_windows_extra_usage_and_plan() {
        let usage = parse_claude_usage(
            &json!({
                "five_hour": { "utilization": 12.5, "resets_at": "2026-11-16T12:00:00Z" },
                "seven_day": { "utilization": 40 },
                "extra_usage": { "is_enabled": true, "monthly_limit": 50, "used_credits": 12.345, "currency": "EUR" }
            }),
            Some("max"),
            None,
        );
        assert_eq!(usage.plan.as_deref(), Some("Claude Max"));
        assert_eq!(usage.windows.len(), 3);
        assert_eq!(usage.windows[2].remaining, Some(37.66));
        assert_eq!(usage.windows[2].unit.as_deref(), Some("EUR"));
        assert_eq!(usage.allowance, autopilot_contracts::harness::HarnessAllowanceKind::Windowed);
        let empty = parse_claude_usage(&json!({}), None, Some("tier_4"));
        assert_eq!(empty.detail.as_deref(), Some("The provider returned no active usage windows."));
        assert_eq!(empty.plan.as_deref(), Some("Claude tier_4"));
        assert_eq!(parse_claude_usage(&Value::Null, None, None).status, HarnessUsageStatus::Error);
    }

    #[tokio::test]
    async fn the_cli_list_wins_over_the_endpoint() {
        let probe = Probe { app_state: None, bootstrap: ok(json!({ "additional_model_options": [{ "value": "x" }] })), urls: Mutex::default() };
        let sources = Sources {
            cli: Some(json!({ "models": [{ "value": "default" }, { "value": "opus", "displayName": "Opus", "description": "Most capable" }] })),
            token: Some("t"),
        };
        let catalog = models(&harness(), None, &probe, &sources).await;
        assert_eq!(catalog.status, HarnessModelStatus::Ok);
        assert_eq!(catalog.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["opus"]);
        assert!(probe.urls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_bootstrap_endpoint_answers_when_the_cli_does_not() {
        let probe = Probe { app_state: None, bootstrap: ok(json!({ "additional_model_options": [{ "value": "sonnet", "label": "Sonnet" }] })), urls: Mutex::default() };
        let catalog = models(&harness(), None, &probe, &Sources { cli: None, token: Some("t") }).await;
        assert_eq!(catalog.models[0].id, "sonnet");
        assert_eq!(probe.urls.lock().unwrap().as_slice(), [BOOTSTRAP_URL]);
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_cached_list() {
        let probe = Probe {
            app_state: Some(json!({ "additionalModelOptionsCache": [{ "value": "opus", "label": "Opus" }] })),
            bootstrap: FetchJsonResult { status: 401, body: Value::Null, retry_after: None, error: Some("HTTP 401".into()) },
            urls: Mutex::default(),
        };
        let catalog = models(&harness(), None, &probe, &Sources { cli: None, token: Some("t") }).await;
        assert_eq!(catalog.status, HarnessModelStatus::Unavailable);
        assert!(catalog.stale);
        assert_eq!(catalog.models[0].id, "opus");
    }
}
