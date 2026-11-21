//! The routes this server answers itself. Everything else is forwarded to
//! the TypeScript API (see `proxy`).

mod health;
mod mcp;
mod memory;
mod routing;
mod settings;
mod tools;

use axum::Router;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().merge(health::routes()).merge(mcp::routes()).merge(memory::routes()).merge(settings::routes()).merge(routing::routes()).merge(tools::routes())
}
