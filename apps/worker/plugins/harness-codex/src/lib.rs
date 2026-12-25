
mod adapter;
pub mod app_server;
mod auth;
mod probes;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage};
use autopilot_worker_kit::autopilot_mcp::Servers;
use autopilot_worker_kit::harness::definitions_from_json;
use autopilot_worker_kit::models::ModelProbe;
use autopilot_worker_kit::sessions::SessionFile;
use autopilot_worker_kit::{AdapterContext, AdapterResult, WorkerHarness, WorkerPlugin};

pub use adapter::{codex_args, sandbox_config, CodexArgs};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-codex/definition.json");

pub struct Codex;

#[async_trait]
impl WorkerHarness for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        adapter::run(ctx).await
    }

    async fn export_session(&self, ctx: &AdapterContext, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
        adapter::export_session(ctx, session_id).await
    }

    async fn import_session(&self, ctx: &AdapterContext, session_id: &str, from: &str, files: &[SessionFile]) -> anyhow::Result<bool> {
        adapter::import_session(ctx, session_id, from, files).await
    }

    fn own_mcp_servers(&self) -> anyhow::Result<Servers> {
        adapter::own_mcp_servers(&adapter::ambient_home())
    }

    async fn account(&self, config_dir: &Path) -> Option<String> {
        auth::read_codex_auth(config_dir, None, false).await.account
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
        Some(Ok(probes::models(harness, config_path, probe).await))
    }
}

pub fn plugin() -> WorkerPlugin {
    WorkerPlugin { id: "autopilot.harness-codex", definitions: definitions_from_json(DEFINITION), harnesses: vec![Arc::new(Codex)] }
}
