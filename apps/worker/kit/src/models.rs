//! Shared pieces for a harness's model probe: running the CLI, parsing lists,
//! redacting errors. [`cli_model_catalog`] is the whole probe for a CLI with a
//! `models` command; harnesses that need more provide their own.

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessModel, HarnessModelCatalog, HarnessModelStatus};
use regex::Regex;
use serde_json::Value;

use crate::binaries::harness_binary;
use crate::command::{self, CommandOptions};
use crate::env::Env;
use crate::http::{fetch_json, FetchJsonResult};

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_MODELS: usize = 300;

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new("\u{1b}\\[[0-9;]*m").unwrap());

#[derive(Debug, Clone, Default)]
pub struct CommandResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// What a model probe reads the outside world through; tests replace it.
#[async_trait]
pub trait ModelProbe: Send + Sync {
    async fn run(&self, binary: &str, args: &[String], env: &Env) -> CommandResult;
    async fn fetch_json(&self, url: &str, headers: &[(String, String)]) -> FetchJsonResult;
    async fn read_json(&self, file: &Path) -> Option<Value>;
}

/// The real probe: the CLI with a timeout, the network with sanitised errors.
pub struct LiveProbe;

#[async_trait]
impl ModelProbe for LiveProbe {
    async fn run(&self, binary: &str, args: &[String], env: &Env) -> CommandResult {
        run_command(binary, args, env).await
    }

    async fn fetch_json(&self, url: &str, headers: &[(String, String)]) -> FetchJsonResult {
        fetch_json(url, headers, PROBE_TIMEOUT, true).await
    }

    async fn read_json(&self, file: &Path) -> Option<Value> {
        crate::json::read_json_file(file).await
    }
}

/// Run a probe command with `NO_COLOR` and `CI` set and the probe timeout.
pub async fn run_command(binary: &str, args: &[String], env: &Env) -> CommandResult {
    let mut full = env.clone();
    full.insert("NO_COLOR".into(), "1".into());
    full.insert("CI".into(), "1".into());
    let out = command::output(binary, args, CommandOptions { full_env: Some(&full), timeout: Some(PROBE_TIMEOUT), ..Default::default() }).await;
    CommandResult { code: out.code, stdout: out.stdout, stderr: out.stderr }
}

pub fn strip_ansi(text: &str) -> String {
    ANSI.replace_all(text, "").into_owned()
}

pub fn clean_lines(text: &str) -> Vec<String> {
    strip_ansi(text).split('\n').map(|line| line.trim_end_matches('\r').trim().to_owned()).filter(|line| !line.is_empty()).collect()
}

/// A model id from a list entry; headers and blanks are not ids.
pub fn model_id(value: Option<&Value>) -> Option<String> {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(available models|default model|models|name|id)[:.]?$").unwrap());
    let raw = value?.as_str()?.trim();
    let id = strip_one_quote(raw);
    if id.is_empty() || autopilot_contracts::js::length(id) > 240 || HEADER.is_match(id) {
        return None;
    }
    Some(id.to_owned())
}

/// `value.replace(/^["']|["']$/g, "")`: at most one quote off each end.
fn strip_one_quote(raw: &str) -> &str {
    let start = raw.strip_prefix(['"', '\'']).unwrap_or(raw);
    start.strip_suffix(['"', '\'']).unwrap_or(start)
}

pub fn model_id_str(value: &str) -> Option<String> {
    model_id(Some(&Value::String(value.to_owned())))
}

pub fn dedupe(models: Vec<HarnessModel>) -> Vec<HarnessModel> {
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for model in models {
        if !seen.insert(model.id.clone()) {
            continue;
        }
        result.push(model);
        if result.len() >= MAX_MODELS {
            break;
        }
    }
    result
}

pub fn from_id(id: &str, label: Option<&str>) -> HarnessModel {
    let label = label.map(str::trim).filter(|label| !label.is_empty()).unwrap_or(id);
    HarnessModel { id: id.to_owned(), label: label.to_owned(), description: None, default: None }
}

static BULLET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([*•]|[-–—])\s+").unwrap());

pub fn strip_bullet(line: &str) -> String {
    BULLET.replace(line, "").trim().to_owned()
}

/// A list item line (`- x`, `* x`, `• x`).
pub fn is_bullet(line: &str) -> bool {
    BULLET.is_match(line)
}

/// A CLI's list heading (`Available models:`), never a model.
pub fn is_list_heading(line: &str) -> bool {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(available models|models)[:.]?$").unwrap());
    HEADING.is_match(line)
}

/// The id in a `Default model: <id>` line.
pub fn default_model_line(line: &str) -> Option<String> {
    static DEFAULT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^default model:\s*(\S*)").unwrap());
    DEFAULT.captures(line).map(|caps| caps[1].to_owned())
}

/// Strip a trailing `(default)` marker; `true` when there was one.
pub fn strip_default_mark(line: &str) -> (String, bool) {
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*\(default\)$").unwrap());
    let marked = MARK.is_match(line);
    (MARK.replace(line, "").into_owned(), marked)
}

/// Provider model endpoints differ only in wrapper key; normalise all of them.
pub fn parse_provider_models(payload: &Value) -> Vec<HarnessModel> {
    let Some(root) = payload.as_object() else { return Vec::new() };
    // `additional_model_options` is Claude Code's bootstrap endpoint; the rest
    // are the provider APIs and Codex's `debug models`.
    let Some(rows) = ["data", "models", "items", "results", "additional_model_options"].iter().find_map(|key| root.get(*key)?.as_array())
    else {
        return Vec::new();
    };
    let mut models = Vec::new();
    for row in rows {
        if row.is_string() {
            if let Some(id) = model_id(Some(row)) {
                models.push(from_id(&id, None));
            }
            continue;
        }
        let Some(entry) = row.as_object() else { continue };
        // A disabled Claude option is not usable; a model hidden from Codex's
        // own picker is not a choice the user should see.
        let disabled_reason = entry.get("disabled_reason").and_then(Value::as_str).is_some_and(|reason| !reason.trim().is_empty());
        let hidden = entry.get("visibility").and_then(Value::as_str).is_some_and(|v| v.to_lowercase() == "hide");
        if entry.get("disabled") == Some(&Value::Bool(true)) || disabled_reason || hidden {
            continue;
        }
        let first = |keys: &[&str]| keys.iter().find_map(|key| entry.get(*key).filter(|v| !v.is_null()));
        let Some(id) = model_id(first(&["id", "model", "value", "slug", "name"])) else { continue };
        let label = model_id(first(&["display_name", "displayName", "label", "name"]));
        let description = model_id(first(&["description", "summary"]));
        let mut model = from_id(&id, Some(label.as_deref().unwrap_or(&id)));
        if let Some(description) = description {
            model.description = Some(Some(description));
        }
        if entry.get("is_default") == Some(&Value::Bool(true)) {
            model.default = Some(true);
        }
        models.push(model);
    }
    dedupe(models)
}

/// The first line of an error, with anything token-shaped redacted.
pub fn sanitize_detail(text: &str, fallback: &str) -> String {
    static JWT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{8,}\b").unwrap());
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(sk|pk|api|key|token|secret)[-_][A-Za-z0-9_-]{8,}\b").unwrap());
    static ASSIGN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)((?:api[_-]?key|access[_-]?token|refresh[_-]?token|authorization|bearer|secret)\s*[:=]\s*)\S+").unwrap());
    let Some(first) = clean_lines(text).into_iter().next() else { return fallback.to_owned() };
    let redacted = JWT.replace_all(&first, "[redacted]");
    let redacted = KEY.replace_all(&redacted, "[redacted]");
    let redacted = ASSIGN.replace_all(&redacted, "${1}[redacted]").into_owned();
    let safe = if autopilot_contracts::js::length(&redacted) > 240 {
        format!("{}…", autopilot_contracts::js::slice(&redacted, 0, 237))
    } else {
        redacted
    };
    if safe.is_empty() {
        fallback.to_owned()
    } else {
        safe
    }
}

/// A catalog listing `models` live now.
pub fn ok_catalog(models: Vec<HarnessModel>) -> HarnessModelCatalog {
    HarnessModelCatalog { status: HarnessModelStatus::Ok, models, stale: false, checked_at: Some(autopilot_contracts::js::now_iso()), detail: None }
}

/// A catalog that could not be read.
pub fn error_catalog(detail: String) -> HarnessModelCatalog {
    HarnessModelCatalog { status: HarnessModelStatus::Error, models: Vec::new(), stale: false, checked_at: None, detail: Some(detail) }
}

/// A catalog from the CLI's own model command, parsed by `parse`.
pub async fn cli_model_catalog(
    harness: &DetectedHarness,
    args: &[String],
    parse: impl Fn(&str) -> Vec<HarnessModel>,
    env: &Env,
    probe: &dyn ModelProbe,
) -> HarnessModelCatalog {
    let binary = harness_binary(&harness.id, harness.path.as_deref().unwrap_or(&harness.id));
    let result = probe.run(&binary, args, env).await;
    let models = if result.code == 0 { parse(&result.stdout) } else { Vec::new() };
    if !models.is_empty() {
        return ok_catalog(models);
    }
    let fallback = if result.code == 0 {
        format!("{} returned no models.", harness.name)
    } else {
        format!("{} could not list models (exit {}).", harness.name, result.code)
    };
    let source = if result.stderr.is_empty() { &result.stdout } else { &result.stderr };
    error_catalog(format!("{}'s model command failed: {}", harness.name, sanitize_detail(source, &fallback)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provider_lists_normalise() {
        let models = parse_provider_models(&json!({
            "data": [
                { "id": "a", "display_name": "A", "is_default": true },
                { "id": "b", "disabled": true },
                { "slug": "c", "visibility": "hide" },
                "d",
                { "id": "a" }
            ]
        }));
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a", "d"]);
        assert_eq!(models[0].label, "A");
        assert_eq!(models[0].default, Some(true));
    }

    #[test]
    fn details_redact_tokens() {
        assert_eq!(sanitize_detail("\u{1b}[31mbad api_key=sk-1234567890abc\nmore", "x"), "bad api_key=[redacted]");
        assert_eq!(sanitize_detail("", "fallback"), "fallback");
        assert_eq!(model_id(Some(&json!("\"gpt-5\""))), Some("gpt-5".into()));
        assert_eq!(model_id(Some(&json!("Models:"))), None);
        assert_eq!(strip_bullet("- sonnet"), "sonnet");
    }
}
