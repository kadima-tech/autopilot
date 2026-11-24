//! `autopilot-server`: the Autopilot control plane. The library is the
//! server; this binary reads the configuration and runs it.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use autopilot_server::config::{self, Config};
use autopilot_server::db::Database;
use autopilot_server::legacy::Legacy;
use autopilot_server::state::AppState;
use autopilot_server::{app, auth, env};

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

    let state = AppState {
        config: config.clone(),
        db: database.pool.clone(),
        legacy: legacy.clone(),
        memory_rebuilds: Default::default(),
    };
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
