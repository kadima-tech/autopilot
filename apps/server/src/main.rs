//! `autopilot-server`: the Autopilot control plane.
//!
//! It owns the public port and the database. Routes that have been ported
//! answer here; every other request is forwarded to the TypeScript API, which
//! this process starts on a private port against the same database and keeps
//! running (see `legacy`). Moving a route is adding it to `routes` and
//! deleting it from `apps/api`; see `docs/server.md`.

mod auth;
mod config;
mod db;
mod domain;
mod env;
mod http;
mod legacy;
mod lock;
mod plugins;
mod proxy;
mod routes;
mod state;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn_with_state;
use axum::Router;

use crate::config::Config;
use crate::db::Database;
use crate::legacy::Legacy;
use crate::state::AppState;

/// The whole HTTP surface: this server's routes, then the TypeScript API for
/// everything else, including a method a ported path has no handler for.
pub fn app(state: AppState) -> Router {
    Router::new()
        .merge(auth::routes())
        .merge(routes::router())
        .route_layer(from_fn_with_state(state.clone(), auth::require_operator))
        // Outside auth, so a refusal carries the CORS headers too.
        .route_layer(from_fn_with_state(state.clone(), proxy::cors))
        .fallback(proxy::forward)
        .method_not_allowed_fallback(proxy::forward)
        .layer(from_fn_with_state(state.clone(), proxy::parity))
        .layer(DefaultBodyLimit::max(http::BODY_LIMIT))
        .with_state(state)
}

async fn shutdown_signal() {
    let mut terminate =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("installing SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

async fn run() -> Result<()> {
    let config = Arc::new(Config::from_env(config::find_repo_root())?);
    auth::assert_safe_bind(&config.host, &config.auth)?;

    println!("[server] starting: open database");
    let database = Database::open(&config).await?;

    println!("[server] starting: TypeScript API");
    let legacy = match Legacy::start(&config, &database.url).await {
        Ok(legacy) => legacy,
        Err(err) => {
            database.close().await;
            return Err(err);
        }
    };

    let state = AppState { config: config.clone(), db: database.pool.clone(), legacy: legacy.clone() };
    let address = format!("{}:{}", config.host, config.port);
    let listener = match tokio::net::TcpListener::bind(&address).await {
        Ok(listener) => listener,
        Err(err) => {
            legacy.stop().await;
            database.close().await;
            return Err(err).with_context(|| format!("listening on {address}"));
        }
    };
    println!("[server] listening on http://{address}");
    println!("[server] data dir {}", config.data_dir.display());
    println!(
        "[server] database {}",
        if database.is_embedded() { "embedded (PGlite)" } else { "DATABASE_URL" }
    );
    println!(
        "[server] auth {}",
        if config.auth.api_token.is_some() { "required (operator token)" } else { "off (loopback only)" }
    );

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, app(state))
            .with_graceful_shutdown(async {
                let _ = stop_rx.await;
            })
            .await
    });
    shutdown_signal().await;
    println!("[server] stopping");
    let _ = stop_tx.send(());
    // Clients hold `/api/stream` open; graceful shutdown would wait for them forever.
    let _ = tokio::time::timeout(Duration::from_secs(3), server).await;
    legacy.stop().await;
    database.close().await;
    Ok(())
}

fn main() {
    let repo_root = config::find_repo_root();
    // Before any thread exists: the environment is written here.
    env::load_project_env(repo_root.as_deref());
    let runtime = tokio::runtime::Runtime::new().expect("starting the async runtime");
    if let Err(err) = runtime.block_on(run()) {
        eprintln!("[server] fatal: {err:#}");
        std::process::exit(1);
    }
    // Connections still open after the grace period are not waited for.
    runtime.shutdown_timeout(Duration::from_secs(1));
}
