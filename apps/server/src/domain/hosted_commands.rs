//! The commands this server runs only when it hosts the plugins
//! (`AUTOPILOT_PLUGIN_HOST=rust`), because they call forge or tracker code:
//! creating projects and repositories, and starting work. With
//! `typescript` they are forwarded, since the TypeScript runtime holds the
//! plugins then.

use autopilot_contracts::commands::CommandInput;
use serde_json::Value;
use sqlx::PgPool;

use crate::domain::commands::{done, refused};
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::domain::worker_hub::WorkerHub;
use crate::domain::{project_repositories, tasks};
use crate::plugin_host::PluginHost;

pub const COMMANDS: &[&str] = &["project.create", "project.addRepository", "forge.repository.create", "task.create", "task.retry"];

/// What these commands reach besides the database.
pub struct Reach<'a> {
    pub db: &'a PgPool,
    pub data_dir: &'a std::path::Path,
    pub host: &'a PluginHost,
    pub hub: Option<&'a WorkerHub>,
}

fn answer(outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(result) => done(result),
        Err(error) => refused(error),
    }
}

pub async fn execute(reach: &Reach<'_>, command: &CommandInput) -> anyhow::Result<Value> {
    Ok(answer(match command {
        CommandInput::ProjectCreate(input) => project_repositories::create_project(reach, input).await?,
        CommandInput::ProjectAddRepository(input) => project_repositories::add_repository(reach, input).await?,
        CommandInput::ForgeRepositoryCreate(input) => project_repositories::create_forge_repository(reach, input).await?,
        CommandInput::TaskCreate(input) => tasks::create_task(reach, input, SETTINGS_ACTOR).await?,
        CommandInput::TaskRetry(input) => tasks::retry_task(reach.db, &input.run_id, SETTINGS_ACTOR).await?,
        other => anyhow::bail!("{} is not a hosted command", other.kind()),
    }))
}
