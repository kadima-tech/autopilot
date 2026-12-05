//! `autopilot-server`: the Autopilot control plane. The library is the
//! server; this binary reads the configuration and runs it.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use autopilot_server::config::{self, Config, PluginHostMode, StreamMode, WorkerHubMode};
use autopilot_server::db::Database;
use autopilot_server::domain::integration_sync;
use autopilot_server::domain::terminals::TerminalManager;
use autopilot_server::domain::step_runs::StepRuns;
use autopilot_server::domain::worker_hub::{RunContext, WorkerHub};
use autopilot_server::legacy::Legacy;
use autopilot_server::plugin_host::{PluginHost, PluginLink};
use autopilot_server::state::AppState;
use autopilot_server::stream::StreamHub;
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
    println!("[server] starting: schema");
    if let Err(err) = prepare_database(&config, &database).await {
        database.close().await;
        return Err(err);
    }
    autopilot_server::domain::app_update::init(&config.data_dir).await;

    if config.legacy_off {
        println!("[server] TypeScript API off (AUTOPILOT_LEGACY=off): what it would answer is refused with 501");
    } else {
        println!("[server] starting: TypeScript API");
    }
    let hub_link = (config.worker_hub == WorkerHubMode::Rust && !config.legacy_off).then(auth::random_secret);
    let plugin_link = (config.plugin_host == PluginHostMode::Rust).then(|| PluginLink::new(&config));
    let legacy = match Legacy::start(&config, &database.url, hub_link.as_deref(), plugin_link.as_ref()).await {
        Ok(legacy) => legacy,
        Err(err) => {
            database.close().await;
            return Err(err);
        }
    };

    // The demo project a fresh install starts with; the TypeScript API seeds it when it runs.
    if config.legacy_off {
        if let Err(err) = autopilot_server::domain::seed::ensure_seed(&database.pool, &config.data_dir).await {
            eprintln!("[server] could not seed the demo project: {err:#}");
        }
    }
    // After the TypeScript API applied the schema, before any request is served, as its boot did.
    autopilot_server::domain::conductor::sync_at_start(&database.pool, &config.data_dir).await;
    match autopilot_server::domain::note_capture::recover(&database.pool).await {
        Ok(0) => {}
        Ok(resumed) => println!("[server] resumed routing {resumed} note capture(s)"),
        Err(err) => eprintln!("[server] could not resume the pending note captures: {err}"),
    }

    let hub = match (config.worker_hub, hub_link) {
        (WorkerHubMode::Rust, link) => {
            let hub = WorkerHub::new(database.pool.clone(), config.auth.clone());
            hub.configure_workspace(&config.data_dir).await;
            hub.recover_leases().await;
            tokio::spawn(hub.clone().run_expiry());
            match link {
                Some(token) => {
                    tokio::spawn(hub.clone().run_link(legacy.authority.clone(), token));
                }
                None => hub.run_unlinked(),
            }
            Some(hub)
        }
        (WorkerHubMode::TypeScript, _) => None,
    };
    let stream = match config.stream {
        StreamMode::Rust => match StreamHub::listen(&database.url, database.pool.clone()).await {
            Ok(stream) => Some(stream),
            Err(err) => {
                legacy.stop().await;
                database.close().await;
                return Err(err).context("listening for stream announcements");
            }
        },
        StreamMode::TypeScript => None,
    };
    let terminals = Arc::new(TerminalManager::default());
    let step_runs = Arc::new(StepRuns::default());
    let plugin_host = match config.plugin_host {
        PluginHostMode::Rust => {
            println!("[server] starting: plugins");
            let token = plugin_link.as_ref().map(|link| link.token.clone()).unwrap_or_default();
            let host = PluginHost::new(&config, database.pool.clone(), &database.url, token);
            if host.is_none() {
                eprintln!("[server] AUTOPILOT_PLUGIN_HOST=rust needs the checkout's TypeScript; the TypeScript API runs the plugins");
            }
            if let Some(host) = &host {
                host.attach_hub(hub.clone());
                // Before listening: a client would otherwise see every plugin as not running.
                if let Err(err) = host.reload().await {
                    eprintln!("[server] the plugins did not start: {err:#}");
                }
                if let Some(every) = integration_sync::poll_interval(|name| std::env::var(name).ok()) {
                    integration_sync::start_polling(database.pool.clone(), host, every);
                }
            }
            host
        }
        PluginHostMode::TypeScript => None,
    };
    if let Some(hub) = &hub {
        if let Some(host) = &plugin_host {
            hub.own_runs(RunContext { data_dir: config.data_dir.clone(), public_url: config.public_url.clone(), plugin_host: host.clone() });
            hub.recover_turns().await;
            if let Err(err) = autopilot_server::domain::checkout_provisioning::clear(&database.pool).await {
                eprintln!("[server] could not end the Verify steps a restart interrupted: {err}");
            }
            // Repository preparation runs in memory; restart what the previous process left unfinished.
            if let Err(err) = autopilot_server::domain::workstream_prepare::prepare_pending(hub, &database.pool).await {
                eprintln!("[server] could not resume preparing repositories: {err}");
            }
            if let Err(err) = autopilot_server::domain::agent_threads::listen_for_run_ends(&database.url, hub.clone()).await {
                legacy.stop().await;
                database.close().await;
                return Err(err).context("listening for the runs agent threads wait on");
            }
            let core = autopilot_server::domain::hosted_commands::Core { db: database.pool.clone(), data_dir: config.data_dir.clone(), host: host.clone(), hub: Some(hub.clone()) };
            autopilot_server::domain::integration::start_change_sync(core);
            tokio::spawn(hub.clone().run_bridge(database.url.clone()));
        }
        tokio::spawn(hub.clone().run_dispatch());
    }
    let state = AppState {
        config: config.clone(),
        db: database.pool.clone(),
        legacy: legacy.clone(),
        memory_rebuilds: Default::default(),
        hub,
        stream,
        terminals: terminals.clone(),
        step_runs: step_runs.clone(),
        plugin_host: plugin_host.clone(),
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
    println!("[server] worker hub {}", if config.worker_hub == WorkerHubMode::Rust { "rust" } else { "typescript" });
    println!("[server] stream {}", config.stream.as_str());
    println!("[server] plugin host {}", if plugin_host.is_some() { "rust" } else { "typescript" });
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
    terminals.close_all();
    step_runs.close_all();
    if let Some(host) = &plugin_host {
        host.stop().await;
    }
    legacy.stop().await;
    database.close().await;
    Ok(())
}

/// The schema, before anything reads the database: a TypeScript API started
/// after it finds it current. With no TypeScript API, a database only it can
/// still move is refused rather than opened half-migrated.
async fn prepare_database(config: &Config, database: &Database) -> Result<()> {
    autopilot_server::db::boot_database(&database.pool).await.context("applying the database schema")?;
    if config.legacy_off {
        let unmoved = autopilot_server::db::unmoved_chat_tables(&database.pool).await?;
        anyhow::ensure!(
            unmoved.is_empty(),
            "this database still has {} from an older build, which only the TypeScript API moves; start once without AUTOPILOT_LEGACY=off",
            unmoved.join(", ")
        );
    }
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
