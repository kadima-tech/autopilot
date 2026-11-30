//! The routes this server answers itself. Everything else is forwarded to
//! the TypeScript API (see `proxy`).

mod commands;
mod health;
mod mcp;
mod memory;
mod project_workflow;
mod references;
mod routing;
mod settings;
mod stages;
mod tools;

use axum::Router;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().merge(commands::routes()).merge(health::routes()).merge(mcp::routes()).merge(memory::routes())
        .merge(project_workflow::routes()).merge(references::routes()).merge(routing::routes())
        .merge(settings::routes()).merge(stages::routes()).merge(tools::routes())
}
