
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage};
use autopilot_contracts::harnesses::HarnessDefinition;

use crate::context::{AdapterContext, AdapterResult};
use crate::env::Env;
use crate::models::ModelProbe;

/// `kind` is the credential method's kind, or `broker` for a token the broker minted; the value is never logged or returned.
#[derive(Clone)]
pub struct UsageCredential {
    pub kind: String,
    pub value: String,
    pub account_id: Option<String>,
    pub plan: Option<String>,
}

/// A hook a harness does not provide falls back to a neutral default.
#[async_trait]
pub trait WorkerHarness: Send + Sync {
    /// Also its adapter name.
    fn id(&self) -> &'static str;

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult>;

    fn config_env(&self, _config_path: &Path) -> Env {
        Env::new()
    }

    async fn account(&self, _config_dir: &Path) -> Option<String> {
        None
    }

    /// Read-only: never refreshes a credential.
    async fn usage(&self, _instance: &HarnessInstance) -> Option<anyhow::Result<HarnessUsage>> {
        None
    }

    /// Read-only: never refreshes the credential.
    async fn credential_usage(&self, _credential: &UsageCredential) -> Option<HarnessUsage> {
        None
    }

    fn reads_credential_usage(&self) -> bool {
        false
    }

    async fn models(
        &self,
        _harness: &DetectedHarness,
        _config_path: Option<&Path>,
        _probe: &dyn ModelProbe,
    ) -> Option<anyhow::Result<HarnessModelCatalog>> {
        None
    }

    fn ambient_instance(&self, _runtime_id: &str) -> Option<HarnessInstance> {
        None
    }

    /// Reached as `autopilot-worker harness-helper <id> …`.
    async fn helper(&self, _args: &[String]) -> Option<i32> {
        None
    }

    /// `None` when the harness cannot tell (a keychain login), which Settings reads as signed in; runs on every rescan.
    fn signed_in(&self) -> Option<bool> {
        None
    }
}

/// Only presence is checked; the value is never read.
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

pub fn helper_command(harness_id: &str) -> anyhow::Result<String> {
    let exe = std::env::current_exe()?;
    Ok(format!("{} harness-helper {harness_id}", serde_json::to_string(&exe.display().to_string())?))
}

/// A definition without an adapter is detected and listed but cannot run.
pub struct WorkerPlugin {
    pub id: &'static str,
    pub definitions: Vec<HarnessDefinition>,
    pub harnesses: Vec<Arc<dyn WorkerHarness>>,
}

pub fn definitions_from_json(json: &str) -> Vec<HarnessDefinition> {
    autopilot_contracts::harnesses::plugin_harness_definitions(json)
        .expect("a built-in harness definition matches the contract")
}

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
