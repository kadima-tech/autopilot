//! Running a harness for a turn: settings, the credential environment, the
//! spawn (locally or inside OpenShell) and the failure message.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::context::AdapterContext;
use crate::env::Env;
use crate::process::{harness_limits, stream_process, timeout_message, HarnessLimits, StreamHandlers, StreamResult};
use crate::usage_events::reported_usage_from_event;

/// One harness invocation.
pub struct HarnessRun<'a> {
    pub binary: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Env,
    /// Overrides the configured idle limit.
    pub idle: Option<Duration>,
    /// Overrides the configured total limit.
    pub max: Option<Duration>,
    pub on_line: &'a mut (dyn FnMut(&str) + Send),
    pub on_stderr: Option<&'a mut (dyn FnMut(&str) + Send)>,
}

/// How a harness run ended, with the limits it was held to.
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

/// Give a harness child the run's git access without a config file.
///
/// The credential travels in the lease, is opened in the worker's memory, and
/// reaches one child's environment. `GIT_TERMINAL_PROMPT=0` and SSH batch mode
/// make a refused credential a fast error rather than an interactive login;
/// per-command config entries let a token-bearing header or a credential
/// helper work while leaving the repository's own config untouched.
///
/// The entries travel in `GIT_CONFIG_PARAMETERS` (what `git -c` uses), not
/// `GIT_CONFIG_COUNT`/`KEY_n`/`VALUE_n`: a harness that drops variables whose
/// names look secret (DSH removes `*KEY*`) would leave the count without its
/// keys, and git then refuses every command ("missing config key").
pub fn with_git_access(ctx: &AdapterContext, mut env: Env) -> Env {
    for (name, value) in &ctx.git_env {
        env.insert(name.clone(), value.clone());
    }
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    if !env.contains_key("GIT_SSH_COMMAND") {
        env.insert("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into());
    }
    if !ctx.git_config.is_empty() {
        let added = ctx.git_config.iter().map(|(key, value)| format!("{}={}", sq(key), sq(value)));
        let parameters = env.get(GIT_CONFIG_PARAMETERS).filter(|existing| !existing.trim().is_empty()).cloned().into_iter().chain(added);
        env.insert(GIT_CONFIG_PARAMETERS.into(), parameters.collect::<Vec<_>>().join(" "));
    }
    env
}

const GIT_CONFIG_PARAMETERS: &str = "GIT_CONFIG_PARAMETERS";

/// Single-quote `text` the way git's `sq_quote` does: `'` becomes `'\''`.
fn sq(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Spawn a harness and stream its stdout line by line.
///
/// Every harness reports consumption inside the stream the adapter already
/// reads, so it is sniffed here before the adapter's parser sees the line.
/// A profile that enables OpenShell runs the same command inside a sandbox
/// with an identical contract.
pub async fn run_harness(ctx: &AdapterContext, run: HarnessRun<'_>) -> anyhow::Result<HarnessRunResult> {
    let HarnessRun { binary, args, cwd, env, idle, max, on_line, on_stderr } = run;
    let env = with_git_access(ctx, env);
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

/// A harness CLI that ended with its own failure, as opposed to a platform
/// step around it (the workspace, the commit, the push). Only this may be
/// read as the harness refusing its credential.
#[derive(Debug)]
pub struct HarnessExit {
    pub message: String,
    /// What the harness itself said, without the exit-code preamble.
    pub detail: String,
}

impl std::fmt::Display for HarnessExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HarnessExit {}

/// The error for a harness that did not exit cleanly. Harness errors are often
/// dumps where the first lines carry the reason and the tail the payload, so
/// both ends are kept.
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

/// The harness child's credential environment, never merged into
/// the worker's own environment.
///
/// The account's vault credential when the run has one. Otherwise a key set
/// on the worker itself passes, but only under the variables `harness`'s
/// definition declares for its credentials, and only to that harness: the
/// base environment carries no credentials (see `env::process_env`).
pub fn credential_env(ctx: &AdapterContext, harness: &str) -> Env {
    match ctx.credential.as_ref() {
        Some(credential) => Env::from([(credential.env_var.clone(), credential.value.clone())]),
        None => ambient_credential_env(harness),
    }
}

/// The worker's own values for the credential variables `harness` declares.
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

/// Whether this run's account comes from the vault rather than the machine.
pub fn vault_credential(ctx: &AdapterContext) -> bool {
    ctx.credential.is_some()
}

/// A profile setting as text; `None` when unset, null or empty.
pub fn setting(ctx: &AdapterContext, key: &str) -> Option<String> {
    let value = ctx.profile.as_ref()?.settings.get(key)?;
    let text = match value {
        Value::Null => return None,
        Value::String(text) => text.clone(),
        other => autopilot_contracts::js::to_string(Some(other))?,
    };
    (!text.is_empty()).then_some(text)
}

/// A profile setting as a flag (`true`, `"true"`, `1`, `"1"`).
pub fn setting_flag(ctx: &AdapterContext, key: &str) -> bool {
    let Some(value) = ctx.profile.as_ref().and_then(|profile| profile.settings.get(key)) else { return false };
    matches!(value, Value::Bool(true)) || value.as_str().is_some_and(|text| text == "true" || text == "1") || value.as_f64() == Some(1.0)
}

/// A comma-separated setting as a list.
pub fn list_setting(ctx: &AdapterContext, key: &str) -> Vec<String> {
    setting(ctx, key).map(|value| value.split(',').map(str::trim).filter(|part| !part.is_empty()).map(str::to_owned).collect()).unwrap_or_default()
}

/// The model a harness should run with.
///
/// A profile's explicit setting wins; otherwise the run's model, with the
/// adapter prefix (an Autopilot convention) stripped. The labelled harness
/// default (`default`, `<adapter>/default`) means "do not pass a model".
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

/// Extra CLI arguments from the profile, split on whitespace.
pub fn extra_args(ctx: &AdapterContext) -> Vec<String> {
    setting(ctx, "extraArgs").map(|value| value.split_whitespace().map(str::to_owned).collect()).unwrap_or_default()
}

/// The `XDG_CACHE_HOME` a run uses: the worker's own when set, else `fallback`.
pub fn cache_home(fallback: &Path) -> String {
    crate::env::var("XDG_CACHE_HOME").unwrap_or_else(|| fallback.display().to_string())
}

/// A string field of a stream event, `String(value ?? "")`.
pub fn event_text(event: &Value, key: &str) -> String {
    crate::json::str_of(event.get(key))
}

/// Whether this run pays from a subscription through the credential broker.
/// A subscription run without a broker capability cannot start: it must never
/// fall back to a local login or to credits.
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
        assert_eq!(
            env.get("GIT_CONFIG_PARAMETERS").map(String::as_str),
            Some("'credential.helper'='!f() { echo password=$AUTOPILOT_GITHUB_TOKEN; }; f'")
        );
        assert!(!env.keys().any(|name| name.starts_with("GIT_CONFIG_KEY_")), "no variable a harness might drop as a secret");
    }

    #[test]
    fn existing_git_parameters_are_kept_and_git_reads_the_entries() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::testing::context(dir.path());
        ctx.git_config = vec![
            ("http.https://ctl.example/.extraHeader".into(), "Authorization: Bearer t".into()),
            ("user.name".into(), "O'Brien".into()),
        ];
        let env = with_git_access(&ctx, Env::from([("GIT_CONFIG_PARAMETERS".into(), "'core.quotepath'='false'".into())]));
        let read = |key: &str| {
            let output = std::process::Command::new("git")
                .args(["config", "--get", key])
                .current_dir(dir.path())
                .env_clear()
                .envs(&env)
                .env("PATH", std::env::var("PATH").unwrap_or_default())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "git config --get {key}: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        assert_eq!(read("http.https://ctl.example/.extraheader"), "Authorization: Bearer t");
        assert_eq!(read("user.name"), "O'Brien");
        assert_eq!(read("core.quotepath"), "false", "parameters already set are kept");
    }
}
