//! The routes this server answers itself. Everything else is forwarded to
//! the TypeScript API (see `proxy`).

mod access_grants;
mod agent_tools;
mod app_update;
mod attachments;
mod broker;
mod chat;
mod client_devices;
mod commands;
mod conductor;
mod debug;
mod design;
mod desktop;
mod diffs;
mod environments;
mod forge;
mod git;
mod harnesses;
mod health;
mod integrations;
mod investigations;
mod mcp;
mod memory;
mod note_captures;
mod planning;
mod project_mcps;
mod project_notes;
mod project_tasks;
mod project_workflow;
mod plugin_tools;
mod projects;
mod providers;
mod references;
mod routing;
mod runtimes;
mod settings;
mod stages;
mod stream;
mod supervisor;
mod terminals;
mod tools;
mod usage;
mod vault;
mod verify;
mod worker;
mod workspace;
mod workstreams;

use axum::Router;

use crate::config::StreamMode;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(access_grants::routes())
        .merge(agent_tools::routes())
        .merge(app_update::routes())
        .merge(attachments::routes())
        .merge(broker::routes())
        .merge(chat::routes())
        .merge(client_devices::routes())
        .merge(commands::routes())
        .merge(conductor::routes())
        .merge(debug::routes())
        .merge(design::routes())
        .merge(desktop::routes())
        .merge(diffs::routes())
        .merge(git::routes())
        .merge(harnesses::routes())
        .merge(health::routes())
        .merge(investigations::routes())
        .merge(mcp::routes())
        .merge(memory::routes())
        .merge(note_captures::routes())
        .merge(planning::routes())
        .merge(project_mcps::routes())
        .merge(project_notes::routes())
        .merge(project_tasks::routes())
        .merge(project_workflow::routes())
        .merge(projects::routes())
        .merge(references::routes())
        .merge(routing::routes())
        .merge(runtimes::routes())
        .merge(settings::routes())
        .merge(stages::routes())
        .merge(supervisor::routes())
        .merge(terminals::routes())
        .merge(tools::routes())
        .merge(usage::routes())
        .merge(vault::routes())
        .merge(verify::routes())
        .merge(workspace::routes())
        .merge(workstreams::routes())
        .merge(worker::link_routes())
}

/// `/api/stream` with `AUTOPILOT_STREAM=rust`; with `typescript` it is forwarded unchanged.
pub fn stream(mode: StreamMode) -> Router<AppState> {
    match mode {
        StreamMode::Rust => stream::routes(),
        StreamMode::TypeScript => Router::new(),
    }
}

/// The routes that call plugin code, with `AUTOPILOT_PLUGIN_HOST=rust`; with `typescript` they are forwarded unchanged.
pub fn plugin_host(hosted: bool) -> Router<AppState> {
    if hosted {
        providers::routes().merge(plugin_tools::routes()).merge(forge::routes()).merge(integrations::routes()).merge(environments::routes())
    } else {
        Router::new()
    }
}

/// The TypeScript API's way to the installed plugins' processes, outside operator auth: it shows a secret of its own.
pub fn plugin_link() -> Router<AppState> {
    plugin_tools::link_routes()
}

/// The workers' socket, outside operator auth: a worker proves itself in its `hello`.
pub fn workers() -> Router<AppState> {
    worker::routes()
}
