
mod adapter;
mod approvals;
mod credentials;
mod probes;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage};
use autopilot_worker_kit::autopilot_mcp::{add_with_cli, Servers};
use autopilot_worker_kit::harness::definitions_from_json;
use autopilot_worker_kit::mcp::RunMcpServer;
use autopilot_worker_kit::models::ModelProbe;
use autopilot_worker_kit::sessions::SessionFile;
use autopilot_worker_kit::{AdapterContext, AdapterResult, Env, WorkerHarness, WorkerPlugin};

pub use approvals::claude_run_settings;
pub use credentials::{claude_keychain_service, claude_run_config_env, pick_claude_credential_blob};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-claude/definition.json");

pub struct Claude;

#[async_trait]
impl WorkerHarness for Claude {
    fn id(&self) -> &'static str {
        "claude"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        adapter::run(ctx).await
    }

    async fn export_session(&self, ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
        adapter::export_session(ctx, session_id).await
    }

    async fn import_session(&self, ctx: &AdapterContext, session_id: &str, _from: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
        adapter::import_session(ctx, session_id, files).await
    }

    fn own_mcp_servers(&self) -> anyhow::Result<Servers> {
        adapter::own_mcp_servers(&credentials::settings_dir())
    }

    async fn add_mcp_server(&self, binary: &str, server: &RunMcpServer) -> anyhow::Result<()> {
        add_with_cli(binary, &["--scope", "user"], server).await
    }

    fn config_env(&self, config_path: &Path) -> Env {
        credentials::config_env(config_path)
    }

    async fn account(&self, config_dir: &Path) -> Option<String> {
        probes::account(config_dir).await
    }

    async fn usage(&self, instance: &HarnessInstance) -> Option<anyhow::Result<HarnessUsage>> {
        Some(Ok(probes::usage(instance).await))
    }

    async fn credential_usage(&self, credential: &autopilot_worker_kit::harness::UsageCredential) -> Option<HarnessUsage> {
        probes::credential_usage(credential).await
    }

    fn reads_credential_usage(&self) -> bool {
        true
    }

    async fn models(&self, harness: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe) -> Option<anyhow::Result<HarnessModelCatalog>> {
        Some(Ok(probes::models(harness, config_path, probe, &probes::LiveClaude).await))
    }
}

pub fn plugin() -> WorkerPlugin {
    WorkerPlugin { id: "autopilot.harness-claude", definitions: definitions_from_json(DEFINITION), harnesses: vec![Arc::new(Claude)] }
}
