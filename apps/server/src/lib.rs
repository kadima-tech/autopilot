//! The Autopilot control plane in Rust.
//!
//! It owns the public port and the database. Routes that have been ported
//! answer here; every other request is forwarded to the TypeScript API, which
//! the server starts on a private port against the same database and keeps
//! running (see `legacy`). How a route moves: `docs/server.md`.

pub mod auth;
pub mod config;
pub mod db;
pub mod domain;
pub mod env;
pub mod http;
pub mod legacy;
pub mod lock;
pub mod pglite_runtime;
pub mod plugin_host;
pub mod plugins;
pub mod proxy;
pub mod routes;
pub mod state;
pub mod stream;
pub mod ws;

use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn_with_state;
use axum::Router;

use crate::state::AppState;

/// The whole HTTP surface: this server's routes, then the TypeScript API for
/// everything else, including a method a ported path has no handler for.
pub fn app(state: AppState) -> Router {
    Router::new()
        .merge(auth::routes())
        .merge(routes::router())
        .merge(routes::stream(state.config.stream))
        .merge(routes::plugin_host(state.plugin_host.is_some()))
        .route_layer(from_fn_with_state(state.clone(), auth::require_operator))
        // Outside auth, so a refusal carries the CORS headers too.
        .route_layer(from_fn_with_state(state.clone(), proxy::cors))
        .route_layer(axum::middleware::from_fn(proxy::served_by_rust))
        .merge(routes::workers())
        .merge(routes::plugin_link())
        .fallback(proxy::forward)
        .method_not_allowed_fallback(proxy::forward)
        .layer(from_fn_with_state(state.clone(), domain::user_computer::remember))
        .layer(from_fn_with_state(state.clone(), proxy::parity))
        .layer(DefaultBodyLimit::max(http::BODY_LIMIT))
        .with_state(state)
}
