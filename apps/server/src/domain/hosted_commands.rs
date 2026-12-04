//! The commands this server runs only when it hosts the plugins
//! (`AUTOPILOT_PLUGIN_HOST=rust`), because they call forge or tracker code
//! or deliver workflow events whose handlers are plugin code: creating
//! projects and repositories, starting work, and the board commands that ask
//! the project's workflow for a design ticket (`design.requested`). With
//! `typescript` they are forwarded, since the TypeScript runtime holds the
//! plugins then.

use std::path::PathBuf;
use std::sync::Arc;

use autopilot_contracts::commands::CommandInput;
use serde_json::Value;
use sqlx::PgPool;

use crate::domain::commands::{done, refused};
use crate::domain::worker_hub::WorkerHub;
use crate::domain::{board_commands, design_commands, discovery_decisions, project_repositories, tasks};
use crate::plugin_host::PluginHost;

pub const COMMANDS: &[&str] = &[
    "project.create",
    "project.addRepository",
    "forge.repository.create",
    "task.create",
    "task.retry",
    "projectTask.create",
    "projectTask.reenableDesign",
    "projectNote.refineCreate",
    "projectNote.refineUpdate",
];

/// Commands that resolve approvals, fork a workstream's transcript, or ask a worker to run a reviewer's step, which run here only when this server owns the runs too.
pub const APPROVING_COMMANDS: &[&str] = &["project.update", "workstream.forkTranscript", "workstream.verify"];

/// The commands that may start a ticket through the board's start, which
/// counts the connected computers' slots: they run here only when this
/// server holds the workers' sockets too (`AUTOPILOT_WORKER_HUB=rust`).
pub const BOARD_START_COMMANDS: &[&str] = &["projectTask.update", "projectTask.reorder", "projectTask.decideDiscovery", "projectTask.chooseDiscoveryOption"];

/// Whether this server runs one request with the plugin host: one of
/// [`COMMANDS`], or, with this server's hub owning the runs, a board start
/// command, a design command, or a command on a chat whose turns are
/// granted here (the design chat's `chat.stop`).
pub fn runs_here(kind: &str, payload: Option<&Value>, hub: Option<&WorkerHub>) -> bool {
    if COMMANDS.contains(&kind) {
        return true;
    }
    let owns_turns = hub.is_some_and(|hub| hub.run_context().is_some());
    owns_turns
        && (BOARD_START_COMMANDS.contains(&kind)
            || APPROVING_COMMANDS.contains(&kind)
            || design_commands::COMMANDS.contains(&kind)
            || kind == "chat.stop" && payload.and_then(|payload| payload.pointer("/ref/surface")).and_then(Value::as_str) == Some("design"))
}

/// What these commands reach besides the database.
pub struct Reach<'a> {
    pub db: &'a PgPool,
    pub data_dir: &'a std::path::Path,
    pub host: &'a PluginHost,
    pub hub: Option<&'a WorkerHub>,
}

/// An owned [`Reach`], for work that outlives one request: a plugin
/// handler's call back into this server.
#[derive(Clone)]
pub struct Core {
    pub db: PgPool,
    pub data_dir: PathBuf,
    pub host: Arc<PluginHost>,
    pub hub: Option<Arc<WorkerHub>>,
}

impl Core {
    pub fn reach(&self) -> Reach<'_> {
        Reach { db: &self.db, data_dir: &self.data_dir, host: &self.host, hub: self.hub.as_deref() }
    }
}

fn answer(outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(result) => done(result),
        Err(error) => refused(error),
    }
}

/// A command that may call a plugin or the TypeScript API answers a failure
/// as a refusal, as `CommandService.execute` caught every throw.
fn answer_or_refuse(outcome: anyhow::Result<Result<Value, String>>) -> Value {
    match outcome {
        Ok(outcome) => answer(outcome),
        Err(err) => refused(format!("{err:#}")),
    }
}

pub async fn execute(reach: &Reach<'_>, command: &CommandInput, actor_id: &str) -> anyhow::Result<Value> {
    Ok(match command {
        CommandInput::ProjectCreate(input) => answer(project_repositories::create_project(reach, input).await?),
        CommandInput::ProjectAddRepository(input) => answer(project_repositories::add_repository(reach, input).await?),
        CommandInput::ProjectUpdate(input) => answer(project_repositories::update_project(reach, input, actor_id).await?),
        CommandInput::WorkstreamVerify(input) => crate::domain::workstream_verify::verify(reach, input).await?,
        CommandInput::ForgeRepositoryCreate(input) => answer(project_repositories::create_forge_repository(reach, input).await?),
        CommandInput::TaskCreate(input) => answer(tasks::create_task(reach, input, actor_id).await?),
        CommandInput::TaskRetry(input) => answer(tasks::retry_task(reach.db, &input.run_id, actor_id).await?),
        CommandInput::WorkstreamForkTranscript(input) => answer(crate::domain::fork_transcript::fork_transcript(reach, input, actor_id).await?),
        CommandInput::ProjectTaskDecideDiscovery(input) => answer_or_refuse(discovery_decisions::decide(reach, input, actor_id).await),
        CommandInput::ProjectTaskChooseDiscoveryOption(input) => answer_or_refuse(discovery_decisions::choose(reach, input, actor_id).await),
        CommandInput::ProjectTaskUpdate(input) => answer_or_refuse(board_commands::update_project_task(reach, input, actor_id).await),
        CommandInput::ProjectTaskReorder(input) => answer_or_refuse(board_commands::reorder_project_task(reach, input, actor_id).await),
        CommandInput::DesignTicketStart(_)
        | CommandInput::DesignReviewStart(_)
        | CommandInput::DesignStageRun(_)
        | CommandInput::DesignPrototypeRun(_)
        | CommandInput::DesignMessageSend(_)
        | CommandInput::DesignDesignPick(_)
        | CommandInput::DesignGateDecide(_) => match design_commands::execute(reach, command, actor_id).await {
            Ok(answer) => answer,
            Err(err) => refused(format!("{err:#}")),
        },
        CommandInput::ChatStop(input) => match reach.hub {
            Some(hub) => answer(crate::domain::design_agent::stop(reach.db, hub, &input.r#ref.id).await?),
            None => refused("This control plane does not hold the workers' connections"),
        },
        other => answer(board_commands::execute(reach, other).await?),
    })
}
