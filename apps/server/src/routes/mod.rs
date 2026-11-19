//! The routes this server answers itself. Everything else is forwarded to
//! the TypeScript API (see `proxy`).

mod health;
mod routing;

use axum::Router;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().merge(health::routes()).merge(routing::routes())
}
