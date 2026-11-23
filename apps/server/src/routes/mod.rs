//! The routes this server answers itself. Everything else is forwarded to
//! the TypeScript API (see `proxy`).

mod health;
mod mcp;
mod project_workflow;
mod references;
mod routing;
mod tools;

use axum::Router;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().merge(health::routes()).merge(mcp::routes())
        .merge(project_workflow::routes()).merge(references::routes()).merge(routing::routes()).merge(tools::routes())
}
