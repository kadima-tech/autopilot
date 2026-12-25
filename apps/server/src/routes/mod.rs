mod access_grants;
mod agent_tools;
mod app_update;
mod attachments;
mod broker;
mod chat;
mod canvas;
mod ci_hook;
mod client_devices;
mod commands;
mod conductor;
mod debug;
mod design;
mod desktop;
mod device_files;
mod device_links;
mod devices;
mod diffs;
mod env_switches;
mod environments;
mod forge;
mod git;
mod github;
mod harnesses;
mod health;
mod integrations;
mod investigations;
mod mcp;
mod memory;
mod note_captures;
mod pending;
mod planning;
mod project_mcps;
mod project_services;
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
mod stategraphs;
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

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(access_grants::routes())
        .merge(agent_tools::routes())
        .merge(app_update::routes())
        .merge(attachments::routes())
        .merge(broker::routes())
        .merge(canvas::routes())
        .merge(chat::routes())
        .merge(ci_hook::routes())
        .merge(client_devices::routes())
        .merge(commands::routes())
        .merge(conductor::routes())
        .merge(debug::routes())
        .merge(design::routes())
        .merge(desktop::routes())
        .merge(devices::routes())
        .merge(diffs::routes())
        .merge(device_files::routes())
        .merge(device_links::routes())
        .merge(env_switches::routes())
        .merge(git::routes())
        .merge(github::routes())
        .merge(harnesses::routes())
        .merge(health::routes())
        .merge(investigations::routes())
        .merge(mcp::routes())
        .merge(memory::routes())
        .merge(note_captures::routes())
        .merge(pending::routes())
        .merge(planning::routes())
        .merge(project_mcps::routes())
        .merge(project_services::routes())
        .merge(project_notes::routes())
        .merge(project_tasks::routes())
        .merge(project_workflow::routes())
        .merge(projects::routes())
        .merge(references::routes())
        .merge(routing::routes())
        .merge(runtimes::routes())
        .merge(settings::routes())
        .merge(stages::routes())
        .merge(stategraphs::routes())
        .merge(supervisor::routes())
        .merge(terminals::routes())
        .merge(tools::routes())
        .merge(usage::routes())
        .merge(vault::routes())
        .merge(verify::routes())
        .merge(workspace::routes())
        .merge(workstreams::routes())
}

pub fn stream() -> Router<AppState> {
    stream::routes()
}

pub fn plugin_host() -> Router<AppState> {
    providers::routes().merge(plugin_tools::routes()).merge(forge::routes()).merge(integrations::routes()).merge(environments::routes())
}

pub fn workers() -> Router<AppState> {
    worker::routes()
}
