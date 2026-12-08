//! The Autopilot control plane in Rust.
//!
//! It owns the public port and the database, holds the workers' sockets and
//! serves `/api/stream`, and runs the plugins through the plugin host
//! (`plugin_host`). See `docs/server.md`.

pub mod auth;
pub mod config;
pub mod db;
pub mod domain;
pub mod env;
pub mod http;
pub mod lock;
pub mod node;
pub mod pglite_runtime;
pub mod plugin_host;
pub mod plugins;
pub mod profile_scope;
pub mod proxy;
pub mod routes;
pub mod state;
pub mod stream;
pub mod ws;

use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn_with_state;
use axum::Router;

use crate::state::AppState;

/// The whole HTTP surface: this server's routes, then a built-in plugin's
/// route, a preflight or a 404 for everything else (`proxy::unrouted`).
pub fn app(state: AppState) -> Router {
    Router::new()
        .merge(auth::routes())
        .merge(routes::router())
        .merge(routes::stream())
        .merge(routes::plugin_host())
        // Inside auth: it reads the profile the operator check resolved.
        .route_layer(from_fn_with_state(state.clone(), profile_scope::guard))
        .route_layer(from_fn_with_state(state.clone(), auth::require_operator))
        // Outside auth, so a refusal carries the CORS headers too.
        .route_layer(from_fn_with_state(state.clone(), proxy::cors))
        .route_layer(axum::middleware::from_fn(proxy::served_by_rust))
        .merge(routes::workers())
        .fallback(proxy::unrouted)
        .method_not_allowed_fallback(proxy::unrouted)
        .layer(from_fn_with_state(state.clone(), domain::user_computer::remember))
        .layer(DefaultBodyLimit::max(http::BODY_LIMIT))
        .with_state(state)
}
