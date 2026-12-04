//! The commands that ask a worker to change its own machine and wait for it:
//! installing OpenShell (`sandbox.install`) or a harness CLI
//! (`harness.install`), and re-reading the model lists
//! (`harness.models.refresh`). Port of those cases of
//! `CommandService.execute`; they run here when this server holds the
//! workers' sockets (`AUTOPILOT_WORKER_HUB=rust`) and are forwarded otherwise.

use autopilot_contracts::commands::CommandInput;
use serde_json::{json, Value};

use crate::domain::commands::{done, refused};
use crate::domain::worker_hub::{ExecAnswer, WorkerHub};

pub const COMMANDS: &[&str] = &["sandbox.install", "harness.install", "harness.models.refresh"];

fn answer(outcome: ExecAnswer, fallback: &str) -> Value {
    if !outcome.ok {
        return refused(outcome.detail);
    }
    let message = if outcome.detail.is_empty() { fallback.to_string() } else { outcome.detail };
    done(json!({ "message": message }))
}

pub async fn execute(hub: &WorkerHub, command: &CommandInput) -> Value {
    match command {
        CommandInput::SandboxInstall(input) => answer(hub.install_sandbox(input.runtime_id.as_deref()).await, ""),
        CommandInput::HarnessInstall(input) => answer(hub.install_harness(&input.runtime_id, &input.harness_id).await, ""),
        CommandInput::HarnessModelsRefresh(input) => {
            answer(hub.refresh_models(input.harness_id.as_deref(), input.runtime_id.as_deref()).await, "Model list refreshed.")
        }
        _ => refused("Not a runtime command"),
    }
}
