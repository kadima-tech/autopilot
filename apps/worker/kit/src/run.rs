
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::context::AdapterContext;
use crate::env::Env;
use crate::process::{harness_limits, stream_process, timeout_message, HarnessLimits, StreamHandlers, StreamResult};
use crate::usage_events::reported_usage_from_event;

pub struct HarnessRun<'a> {
    pub binary: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Env,
    pub idle: Option<Duration>,
    pub max: Option<Duration>,
    pub on_line: &'a mut (dyn FnMut(&str) + Send),
    pub on_stderr: Option<&'a mut (dyn FnMut(&str) + Send)>,
}

#[derive(Debug, Clone)]
pub struct HarnessRunResult {
    pub result: StreamResult,
    pub limits: HarnessLimits,
}

impl std::ops::Deref for HarnessRunResult {
    type Target = StreamResult;
    fn deref(&self) -> &StreamResult {
        &self.result
    }
}

/// `GIT_TERMINAL_PROMPT=0` and SSH batch mode make a refused credential a fast error rather than an interactive login.
pub fn with_git_access(ctx: &AdapterContext, mut env: Env) -> Env {
    for (name, value) in &ctx.git_env {
        env.insert(name.clone(), value.clone());
    }
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    if !env.contains_key("GIT_SSH_COMMAND") {
        env.insert("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into());
    }
    if !ctx.git_config.is_empty() {
        let entries = autopilot_contracts::git_access::git_config_env(
            &ctx.git_config,
            env.iter().map(|(name, value)| (name.as_str(), value.as_str())),
        );
        for (name, value) in entries {
            env.insert(name, value);
        }
    }
    env
}

/// Consumption is sniffed from each line before the adapter's parser sees it.
pub async fn run_harness(ctx: &AdapterContext, run: HarnessRun<'_>) -> anyhow::Result<HarnessRunResult> {
    let HarnessRun { binary, args, cwd, env, idle, max, on_line, on_stderr } = run;
    let mut env = with_git_access(ctx, env);
    env.extend(ctx.service_env.iter().cloned());
    let limits = harness_limits(idle, max);
    let sink = ctx.sink.clone();
    let mut sniff = |line: &str| {
        on_line(line);
        if let Some(usage) = crate::json::parse_json_line(line).as_ref().and_then(reported_usage_from_event) {
            sink.report_usage(usage);
        }
    };
    let handlers = StreamHandlers { on_line: &mut sniff, on_stderr };
    let result = if crate::openshell::openshell_enabled(ctx) {
        crate::openshell::run_harness_in_openshell(ctx, &binary, &args, &env, limits, handlers).await?
    } else {
        stream_process(&binary, &args, &cwd, &env, &ctx.cancel, limits, handlers)
            .await
            .map_err(|err| anyhow::anyhow!("spawn {binary} {}", spawn_code(&err)))?
    };
    Ok(HarnessRunResult { result, limits })
}

fn spawn_code(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::NotFound => "ENOENT".into(),
        std::io::ErrorKind::PermissionDenied => "EACCES".into(),
        _ => err.to_string(),
    }
}

/// Only this may be read as the harness refusing its credential, not a platform step around it.
#[derive(Debug)]
pub struct HarnessExit {
    pub message: String,
    pub detail: String,
}

impl std::fmt::Display for HarnessExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HarnessExit {}

/// Both ends are kept: harness dumps carry the reason first and the payload last.
pub fn harness_exit(result: &HarnessRunResult, harness: &str, last_error: &str) -> anyhow::Error {
    if result.aborted {
        return anyhow::anyhow!("cancelled by user");
    }
    if let Some(timeout) = result.timeout {
        return anyhow::anyhow!(timeout_message(harness, timeout, result.limits));
    }
    let lines: Vec<&str> = result.stderr.split('\n').filter(|line| !line.is_empty()).collect();
    let detail = if !last_error.is_empty() {
        last_error.to_owned()
    } else if lines.is_empty() {
        "no output".to_owned()
    } else {
        let mut kept: Vec<&str> = lines.iter().take(4).copied().collect();
        if lines.len() > 8 {
            kept.push("…");
            kept.extend(&lines[lines.len() - 4..]);
        }
        kept.join("\n")
    };
    HarnessExit { message: format!("{harness} exited with {}: {detail}", result.code), detail }.into()
}

/// Never merged into the worker's own environment; a worker-level key passes only under the variables `harness` declares.
pub fn credential_env(ctx: &AdapterContext, harness: &str) -> Env {
    match ctx.credential.as_ref() {
        Some(credential) => Env::from([(credential.env_var.clone(), credential.value.clone())]),
        None => ambient_credential_env(harness),
    }
}

pub fn ambient_credential_env(harness: &str) -> Env {
    let Some(definition) = autopilot_contracts::harnesses::harness_definition(harness) else { return Env::new() };
    definition
        .credentials
        .unwrap_or_default()
        .into_iter()
        .filter_map(|method| method.env_var)
        .filter_map(|name| crate::env::raw_var(&name).map(|value| (name, value)))
        .collect()
}

pub fn vault_credential(ctx: &AdapterContext) -> bool {
    ctx.credential.is_some()
}

pub fn setting(ctx: &AdapterContext, key: &str) -> Option<String> {
    let value = ctx.profile.as_ref()?.settings.get(key)?;
    let text = match value {
        Value::Null => return None,
        Value::String(text) => text.clone(),
        other => autopilot_contracts::js::to_string(Some(other))?,
    };
    (!text.is_empty()).then_some(text)
}

pub fn setting_flag(ctx: &AdapterContext, key: &str) -> bool {
    let Some(value) = ctx.profile.as_ref().and_then(|profile| profile.settings.get(key)) else { return false };
    matches!(value, Value::Bool(true)) || value.as_str().is_some_and(|text| text == "true" || text == "1") || value.as_f64() == Some(1.0)
}

pub fn list_setting(ctx: &AdapterContext, key: &str) -> Vec<String> {
    setting(ctx, key).map(|value| value.split(',').map(str::trim).filter(|part| !part.is_empty()).map(str::to_owned).collect()).unwrap_or_default()
}

/// The labelled harness default (`default`, `<adapter>/default`) means "do not pass a model".
pub fn harness_model(ctx: &AdapterContext, adapter: &str) -> Option<String> {
    let is_default = |value: &str| value == "default" || value == format!("{adapter}/default");
    if let Some(configured) = setting(ctx, "model") {
        return (!is_default(&configured)).then_some(configured);
    }
    let model = ctx.model.trim();
    if model.is_empty() || is_default(model) {
        return None;
    }
    Some(model.strip_prefix(&format!("{adapter}/")).unwrap_or(model).to_owned())
}

pub fn extra_args(ctx: &AdapterContext) -> Vec<String> {
    setting(ctx, "extraArgs").map(|value| value.split_whitespace().map(str::to_owned).collect()).unwrap_or_default()
}

pub fn cache_home(fallback: &Path) -> String {
    crate::env::var("XDG_CACHE_HOME").unwrap_or_else(|| fallback.display().to_string())
}

pub fn event_text(event: &Value, key: &str) -> String {
    crate::json::str_of(event.get(key))
}

/// A subscription run must never fall back to a local login or to credits.
pub fn subscription_billing(ctx: &AdapterContext) -> anyhow::Result<bool> {
    use autopilot_contracts::credential_broker::BillingMode;
    let subscription = ctx.billing.as_ref().is_some_and(|billing| billing.mode == BillingMode::Subscription);
    if subscription && (ctx.broker.is_none() || ctx.control_base.is_none()) {
        anyhow::bail!(
            "subscription usage is selected but the control plane did not issue a broker capability; start a new run or switch the run to API credits"
        );
    }
    Ok(subscription)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_access_reaches_the_child_environment_without_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::testing::context(dir.path());
        ctx.git_env = vec![("AUTOPILOT_GITHUB_TOKEN".into(), "tok-123".into())];
        ctx.git_config = vec![("credential.helper".into(), "!f() { echo password=$AUTOPILOT_GITHUB_TOKEN; }; f".into())];
        let env = with_git_access(&ctx, Env::new());
        assert_eq!(env.get("AUTOPILOT_GITHUB_TOKEN").map(String::as_str), Some("tok-123"));
        assert_eq!(env.get("GIT_TERMINAL_PROMPT").map(String::as_str), Some("0"));
        assert_eq!(env.get("GIT_CONFIG_COUNT").map(String::as_str), Some("1"));
        assert_eq!(env.get("GIT_CONFIG_KEY_0").map(String::as_str), Some("credential.helper"));
        assert_eq!(
            env.get("GIT_CONFIG_VALUE_0").map(String::as_str),
            Some("!f() { echo password=$AUTOPILOT_GITHUB_TOKEN; }; f")
        );
    }

    /// A forge may scope a registry token to its host (`npm_config_//host/:_authToken`); the name must reach children unchanged.
    #[cfg(unix)]
    #[test]
    fn a_host_scoped_registry_token_reaches_a_child_process() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::testing::context(dir.path());
        let name = "npm_config_//npm.pkg.github.com/:_authToken";
        ctx.git_env = vec![(name.into(), "tok-123".into())];
        let env = with_git_access(&ctx, Env::new());
        let out = std::process::Command::new("/usr/bin/env").env_clear().envs(&env).output().unwrap();
        let listed = String::from_utf8(out.stdout).unwrap();
        assert!(listed.lines().any(|line| line == format!("{name}=tok-123")), "{listed}");
    }

    #[test]
    fn an_existing_git_config_count_is_kept_and_extended() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::testing::context(dir.path());
        ctx.git_config = vec![("http.https://ctl.example/.extraHeader".into(), "Authorization: Bearer t".into())];
        let env = with_git_access(&ctx, Env::from([("GIT_CONFIG_COUNT".into(), "2".into())]));
        assert_eq!(env.get("GIT_CONFIG_COUNT").map(String::as_str), Some("3"));
        assert_eq!(env.get("GIT_CONFIG_KEY_2").map(String::as_str), Some("http.https://ctl.example/.extraHeader"));
    }
}
