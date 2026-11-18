//! Codex's ChatGPT plan usage and model list.

use std::path::{Path, PathBuf};

use autopilot_contracts::harness::{empty_harness_model_catalog, DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage, HarnessUsageStatus, HarnessUsageWindow};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::json::{num, parse_json_output, text};
use autopilot_worker_kit::models::{error_catalog, ok_catalog, parse_provider_models, sanitize_detail, ModelProbe};
use autopilot_worker_kit::paths::home_dir;
use autopilot_worker_kit::usage::{allowance_of, array_of, bool_of, empty_usage, fetch_usage_json, iso, percent, unavailable, usage_error, window_label};
use serde_json::Value;

use crate::auth::read_codex_auth;

const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

pub fn codex_window(key: &str, value: Option<&Value>, fallback_label: Option<&str>) -> Option<HarnessUsageWindow> {
    let row = value?.as_object()?;
    let get = |keys: &[&str]| keys.iter().find_map(|key| row.get(*key).filter(|v| !v.is_null()));
    let seconds = num(get(&["limit_window_seconds", "window_seconds", "windowSeconds"]));
    let used = percent(get(&["used_percent", "usedPercent", "utilization"]));
    if used.is_none() && seconds.is_none() {
        return None;
    }
    let reset_after = num(row.get("reset_after_seconds"));
    Some(HarnessUsageWindow {
        key: key.to_owned(),
        label: match seconds {
            Some(_) => window_label(seconds),
            None => fallback_label.unwrap_or("Usage window").to_owned(),
        },
        used_percent: used,
        resets_at: iso(get(&["reset_at", "resets_at"]))
            .or_else(|| reset_after.map(|after| autopilot_contracts::js::iso_from_ms(autopilot_contracts::js::now_ms() + after * 1000.0))),
        window_seconds: seconds,
        remaining: None,
        limit: None,
        unit: None,
        unlimited: None,
    })
}

pub fn chat_gpt_plan(plan: Option<&str>) -> Option<String> {
    let value = plan.unwrap_or_default().to_lowercase();
    let named = match value.as_str() {
        "" => return None,
        "plus" => "ChatGPT Plus",
        "pro" => "ChatGPT Pro",
        "team" | "business" => "ChatGPT Team",
        "enterprise" => "ChatGPT Enterprise",
        "free" => "ChatGPT Free",
        "go" => "ChatGPT Go",
        "api" => "OpenAI API",
        other => {
            let mut chars = other.chars();
            let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
            return Some(format!("ChatGPT {first}{}", chars.as_str()));
        }
    };
    Some(named.to_owned())
}

fn credits_window(label: &str, remaining: Option<f64>, unlimited: Option<bool>) -> HarnessUsageWindow {
    HarnessUsageWindow {
        key: "credits".into(),
        label: label.into(),
        used_percent: None,
        resets_at: None,
        window_seconds: None,
        remaining,
        limit: None,
        unit: Some("credits".into()),
        unlimited,
    }
}

pub fn parse_codex_usage(payload: &Value, fallback_plan: Option<&str>) -> HarnessUsage {
    let Some(root) = payload.as_object() else {
        return empty_usage("Codex's usage endpoint returned an empty response.", HarnessUsageStatus::Error);
    };
    let plan = text(root.get("plan_type")).or_else(|| fallback_plan.map(str::to_owned));
    let mut windows = Vec::new();
    if let Some(rate) = root.get("rate_limit").filter(|r| r.is_object()) {
        windows.extend(codex_window("primary", rate.get("primary_window"), None));
        windows.extend(codex_window("secondary", rate.get("secondary_window"), Some("Weekly")));
    }
    for row in array_of(root.get("additional_rate_limits")) {
        let Some(limit) = row.get("rate_limit").filter(|l| l.is_object()) else { continue };
        let name = text(row.get("limit_name")).or_else(|| text(row.get("metered_feature"))).unwrap_or_else(|| "Additional".into());
        windows.extend(codex_window(&format!("additional-{name}"), limit.get("primary_window"), Some(&name)));
    }
    let mut detail = None;
    if let Some(credits) = root.get("credits").filter(|c| c.is_object()) {
        if bool_of(credits.get("unlimited")) {
            windows.push(credits_window("Credits", None, Some(true)));
        } else if bool_of(credits.get("has_credits")) {
            if let Some(balance) = num(credits.get("balance")) {
                windows.push(credits_window("Credit balance", Some(balance), None));
            }
        } else if credits.get("has_credits") == Some(&Value::Bool(false)) {
            detail = Some("No credits remaining.".to_owned());
        }
    }
    HarnessUsage {
        status: HarnessUsageStatus::Ok,
        allowance: allowance_of(&windows),
        plan: chat_gpt_plan(plan.as_deref()),
        subscription: plan,
        detail: if windows.is_empty() { Some(detail.unwrap_or_else(|| "The provider returned no usage windows.".into())) } else { detail },
        windows,
        stale: false,
        fetched_at: Some(autopilot_contracts::js::now_iso()),
    }
}

fn default_home() -> PathBuf {
    home_dir().join(".codex")
}

pub async fn usage(instance: &HarnessInstance) -> HarnessUsage {
    let dir = instance.config_path.as_ref().map(PathBuf::from).unwrap_or_else(default_home);
    let auth = read_codex_auth(&dir, None, false).await;
    let Some(access_token) = auth.access_token else {
        if auth.api_key.is_some() {
            return api_key_usage();
        }
        return unavailable("No Codex sign-in found — run `codex login` to enable usage.");
    };
    fetch_codex_usage(&access_token, auth.account_id.as_deref(), None).await
}

/// An API key has no allowance: requests are billed per token.
fn api_key_usage() -> HarnessUsage {
    let mut usage = unavailable("Codex is signed in with an API key; requests are billed per token and have no subscription allowance.");
    usage.subscription = Some("api".into());
    usage.plan = Some("OpenAI API".into());
    usage
}

/// The ChatGPT plan's windows for one access token.
async fn fetch_codex_usage(access_token: &str, account_id: Option<&str>, fallback_plan: Option<&str>) -> HarnessUsage {
    let mut headers = vec![("Authorization".to_owned(), format!("Bearer {access_token}")), ("Accept".to_owned(), "application/json".to_owned())];
    if let Some(account) = account_id {
        headers.push(("ChatGPT-Account-Id".into(), account.to_owned()));
    }
    let result = fetch_usage_json(USAGE_URL, &headers).await;
    if result.error.is_some() {
        let mut usage = empty_usage(&usage_error("Codex", &result), HarnessUsageStatus::Error);
        usage.fetched_at = Some(autopilot_contracts::js::now_iso());
        return usage;
    }
    parse_codex_usage(&result.body, fallback_plan)
}

/// A configured account: a ChatGPT sign-in the broker holds, or an OpenAI API key.
pub async fn credential_usage(credential: &autopilot_worker_kit::harness::UsageCredential) -> Option<HarnessUsage> {
    match credential.kind.as_str() {
        "broker" => Some(fetch_codex_usage(&credential.value, credential.account_id.as_deref(), credential.plan.as_deref()).await),
        "openai_api_key" => Some(api_key_usage()),
        _ => None,
    }
}

/// `codex debug models` first: the CLI's own catalog, read with the same
/// sign-in a run uses. The ChatGPT and OpenAI endpoints are fallbacks.
pub async fn models(harness: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe) -> HarnessModelCatalog {
    let binary = harness_binary("codex", harness.path.as_deref().unwrap_or("codex"));
    let env = autopilot_worker_kit::harness::harness_config_env(&crate::Codex, config_path);
    let cli = probe.run(&binary, &["debug".into(), "models".into()], &env).await;
    if cli.code == 0 {
        let models = parse_json_output(&cli.stdout).map(|payload| parse_provider_models(&payload)).unwrap_or_default();
        if !models.is_empty() {
            return ok_catalog(models);
        }
    }
    let dir = config_path.map(Path::to_path_buf).unwrap_or_else(default_home);
    let credentials = read_codex_auth(&dir, Some(probe), true).await;
    if credentials.access_token.is_none() && credentials.api_key.is_none() {
        return empty_harness_model_catalog(Some("Codex is not signed in, so its model list cannot be read. Sign in with `codex login`, then retry."), None);
    }
    if let Some(token) = credentials.access_token.as_ref() {
        let mut headers = vec![("Authorization".to_owned(), format!("Bearer {token}")), ("Accept".to_owned(), "application/json".to_owned())];
        if let Some(account) = credentials.account_id.as_ref() {
            headers.push(("ChatGPT-Account-Id".into(), account.clone()));
        }
        let version: String = harness.version.as_deref().unwrap_or("0.0.0").chars().filter(|c| c.is_ascii_alphanumeric() || "-_.!~*'()".contains(*c)).collect();
        let response = probe.fetch_json(&format!("https://chatgpt.com/backend-api/codex/models?client_version={version}"), &headers).await;
        let models = parse_provider_models(&response.body);
        if response.error.is_none() && !models.is_empty() {
            return ok_catalog(models);
        }
    }
    if let Some(key) = credentials.api_key.as_ref() {
        let headers = vec![("Authorization".to_owned(), format!("Bearer {key}")), ("Accept".to_owned(), "application/json".to_owned())];
        let response = probe.fetch_json("https://api.openai.com/v1/models", &headers).await;
        let models = parse_provider_models(&response.body);
        if response.error.is_none() && !models.is_empty() {
            return ok_catalog(models);
        }
    }
    let cli_detail = if cli.code == 0 {
        "Codex returned no models.".to_owned()
    } else {
        let source = if cli.stderr.is_empty() { &cli.stdout } else { &cli.stderr };
        sanitize_detail(source, &format!("Codex's model command failed (exit {}).", cli.code))
    };
    error_catalog(format!("{cli_detail} Retry, or run `codex login` if the sign-in expired."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usage_reads_windows_additional_limits_and_credits() {
        let usage = parse_codex_usage(
            &json!({
                "plan_type": "plus",
                "rate_limit": {
                    "primary_window": { "used_percent": 20, "limit_window_seconds": 18000, "reset_at": 1_800_000_000 },
                    "secondary_window": { "used_percent": 5, "limit_window_seconds": 604800 }
                },
                "additional_rate_limits": [{ "limit_name": "GPT-5", "rate_limit": { "primary_window": { "used_percent": 1 } } }],
                "credits": { "has_credits": true, "balance": "12.5" }
            }),
            None,
        );
        assert_eq!(usage.plan.as_deref(), Some("ChatGPT Plus"));
        let labels: Vec<&str> = usage.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["5-hour window", "Weekly", "GPT-5", "Credit balance"]);
        assert_eq!(usage.windows[3].remaining, Some(12.5));
        let unlimited = parse_codex_usage(&json!({ "credits": { "unlimited": true } }), Some("pro"));
        assert_eq!(unlimited.windows[0].unlimited, Some(true));
        let exhausted = parse_codex_usage(&json!({ "credits": { "has_credits": false } }), None);
        assert_eq!(exhausted.detail.as_deref(), Some("No credits remaining."));
    }
}
