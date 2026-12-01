//! The worker half of a harness plugin.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage};
use autopilot_contracts::harnesses::HarnessDefinition;

use crate::context::{AdapterContext, AdapterResult};
use crate::env::Env;
use crate::models::ModelProbe;

/// A configured account's credential, decrypted in memory to read its
/// allowance. `kind` is the credential method's kind (`claude_code_oauth_token`,
/// `deepseek_api_key`, …) or `broker` for an access token the credential
/// broker minted for a subscription. The value is never logged or returned.
#[derive(Clone)]
pub struct UsageCredential {
    pub kind: String,
    pub value: String,
    /// The vendor account a broker token belongs to, when the broker knows it.
    pub account_id: Option<String>,
    /// The plan the broker recorded for the account, when it knows it.
    pub plan: Option<String>,
}

/// What the worker does for one harness, as opposed to what the harness is
/// (its [`HarnessDefinition`]). Shared code calls these hooks by id; a hook a
/// harness does not provide falls back to a neutral default.
#[async_trait]
pub trait WorkerHarness: Send + Sync {
    /// The harness definition id, which is also its adapter name.
    fn id(&self) -> &'static str;

    /// Drive one run.
    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult>;

    /// Extra variables beyond the declared `configLayout.configDirEnv`.
    fn config_env(&self, _config_path: &Path) -> Env {
        Env::new()
    }

    /// The signed-in identity of a config directory (an email, an organisation).
    async fn account(&self, _config_dir: &Path) -> Option<String> {
        None
    }

    /// The allowance of one instance; read-only, never refreshes a credential.
    /// `None` when this harness has no usage source.
    async fn usage(&self, _instance: &HarnessInstance) -> Option<anyhow::Result<HarnessUsage>> {
        None
    }

    /// The allowance of a configured account, read with its own credential;
    /// read-only, never refreshes it. `None` when this harness has no usage
    /// source for that kind of credential.
    async fn credential_usage(&self, _credential: &UsageCredential) -> Option<HarnessUsage> {
        None
    }

    /// Whether [`Self::credential_usage`] can read anything at all.
    fn reads_credential_usage(&self) -> bool {
        false
    }

    /// The live model list for a config directory (or the ambient one).
    /// `None` when this harness has no model discovery.
    async fn models(
        &self,
        _harness: &DetectedHarness,
        _config_path: Option<&Path>,
        _probe: &dyn ModelProbe,
    ) -> Option<anyhow::Result<HarnessModelCatalog>> {
        None
    }

    /// An identity to report when no config directory exists (an API key in the environment).
    fn ambient_instance(&self, _runtime_id: &str) -> Option<HarnessInstance> {
        None
    }

    /// A command the harness CLI runs back into the worker during a run (an
    /// auth provider, say), reached as `autopilot-worker harness-helper <id> …`.
    /// Returns the exit code; `None` when this harness has no helper.
    async fn helper(&self, _args: &[String]) -> Option<i32> {
        None
    }

    /// Whether the CLI has its own sign-in on this machine; `None` when this
    /// harness cannot tell (a login kept in the OS keychain), which Settings
    /// reads as signed in. Read-only and cheap: it runs on every rescan.
    fn signed_in(&self) -> Option<bool> {
        None
    }
}

/// The machine's own sign-in for a harness, as its definition declares it: a
/// login file (`configLayout.loginFiles`) in the CLI's home (`localLogin.homeEnv`
/// when set, else `~/<configLayout.dirs[0]>`), or one of its credential
/// variables in the worker's environment. Only presence is checked; the value
/// is never read.
pub fn declared_sign_in(harness_id: &str) -> bool {
    let Some(definition) = autopilot_contracts::harnesses::harness_definition(harness_id) else { return false };
    let from_env = definition.credentials.iter().flatten().filter_map(|method| method.env_var.as_deref()).any(|name| crate::env::var(name).is_some());
    if from_env {
        return true;
    }
    let Some(layout) = definition.config_layout.as_ref() else { return false };
    let home = definition
        .local_login
        .as_ref()
        .map(|login| login.home_env.as_str())
        .filter(|name| *name != "HOME")
        .and_then(crate::env::raw_var)
        .map(std::path::PathBuf::from)
        .or_else(|| layout.dirs.first().map(|dir| crate::paths::home_dir().join(dir)));
    let Some(home) = home else { return false };
    layout.login_files.iter().flatten().any(|file| std::fs::metadata(home.join(file)).is_ok_and(|meta| meta.is_file() && meta.len() > 0))
}

/// The shell command that runs this harness's [`WorkerHarness::helper`]
/// through the worker binary, for a CLI that takes a command line.
pub fn helper_command(harness_id: &str) -> anyhow::Result<String> {
    let exe = std::env::current_exe()?;
    Ok(format!("{} harness-helper {harness_id}", serde_json::to_string(&exe.display().to_string())?))
}

/// A built-in plugin's worker half: the harnesses it declares and the code
/// that runs them. A definition without an adapter is detected and listed but
/// cannot run.
pub struct WorkerPlugin {
    pub id: &'static str,
    pub definitions: Vec<HarnessDefinition>,
    pub harnesses: Vec<Arc<dyn WorkerHarness>>,
}

/// Read a built-in plugin's `definition.json`: one definition or a list of them.
pub fn definitions_from_json(json: &str) -> Vec<HarnessDefinition> {
    autopilot_contracts::harnesses::plugin_harness_definitions(json)
        .expect("a built-in harness definition matches the contract")
}

/// What is wrong between definitions and harness modules, or `None`. A harness
/// that declares an adapter needs a module to run it, and a module needs a
/// definition to be offered at all.
pub fn worker_harness_problem(definitions: &[HarnessDefinition], harnesses: &[Arc<dyn WorkerHarness>]) -> Option<String> {
    for definition in definitions {
        if let Some(adapter) = definition.spec.adapter.as_deref() {
            if !harnesses.iter().any(|harness| harness.id() == adapter) {
                return Some(format!("Harness {} declares adapter {adapter}, but no worker module provides it.", definition.id()));
            }
        }
    }
    for harness in harnesses {
        if !definitions.iter().any(|definition| definition.spec.adapter.as_deref() == Some(harness.id())) {
            return Some(format!("Worker harness module {} has no harness definition.", harness.id()));
        }
    }
    None
}

/// The environment that points a harness CLI at one config directory: the
/// variable its definition declares (the parent for a nested layout such as
/// `XDG_CONFIG_HOME/opencode`), plus whatever the harness adds.
pub fn harness_config_env(harness: &dyn WorkerHarness, config_path: Option<&Path>) -> Env {
    let mut env = crate::env::process_env();
    let Some(path) = config_path else { return env };
    let layout = autopilot_contracts::harnesses::harness_definition(harness.id()).and_then(|definition| definition.config_layout);
    if let Some(layout) = layout {
        if let Some(variable) = layout.config_dir_env.filter(|v| !v.is_empty()) {
            let nested = layout.subdir.as_deref().is_some_and(|s| !s.is_empty());
            let dir = if nested { path.parent().unwrap_or(path) } else { path };
            env.insert(variable, dir.display().to_string());
        }
    }
    env.extend(harness.config_env(path));
    env
}
