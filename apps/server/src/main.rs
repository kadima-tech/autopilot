use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use autopilot_server::config::{self, Config};
use autopilot_server::db::Database;
use autopilot_server::domain::integration_sync;
use autopilot_server::domain::terminals::TerminalManager;
use autopilot_server::domain::step_runs::StepRuns;
use autopilot_server::domain::worker_hub::{RunContext, WorkerHub};
use autopilot_server::plugin_host::PluginHost;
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
    let config = Arc::new(Config::from_env()?);
    auth::assert_safe_bind(&config.host, &config.auth)?;

    println!("[server] starting: open database");
    let database = Database::open(&config).await?;
    println!("[server] starting: schema");
    if let Err(err) = prepare_database(&database).await {
        database.close().await;
        return Err(err);
    }
    autopilot_server::domain::app_update::init(&config.data_dir).await;
    if let Err(err) = autopilot_server::domain::seed::ensure_seed(&database.pool, &config.data_dir).await {
        eprintln!("[server] could not seed the demo project: {err:#}");
    }
    autopilot_server::domain::conductor::sync_at_start(&database.pool, &config.data_dir).await;
    match autopilot_server::domain::note_capture::recover(&database.pool).await {
        Ok(0) => {}
        Ok(resumed) => println!("[server] resumed routing {resumed} note capture(s)"),
        Err(err) => eprintln!("[server] could not resume the pending note captures: {err}"),
    }

    let stream = match StreamHub::listen(&database.url, database.pool.clone()).await {
        Ok(stream) => stream,
        Err(err) => {
            database.close().await;
            return Err(err).context("listening for stream announcements");
        }
    };
    println!("[server] starting: plugins");
    let plugin_host = PluginHost::new(&config, database.pool.clone());
    let context = RunContext { data_dir: config.data_dir.clone(), public_url: config.public_url.clone(), plugin_host: plugin_host.clone() };
    let hub = WorkerHub::new(database.pool.clone(), config.auth.clone(), context);
    hub.configure_workspace(&config.data_dir).await;
    hub.recover_leases().await;
    match autopilot_server::domain::planning_actions::recover_applying(&database.pool).await {
        Ok(0) => {}
        Ok(settled) => println!("[server] settled {settled} planning action(s) a restart interrupted"),
        Err(err) => eprintln!("[server] could not settle the planning actions a restart interrupted: {err:#}"),
    }
    match autopilot_server::domain::delegations::recover(&database.pool).await {
        Ok(0) => {}
        Ok(ended) => println!("[server] reported {ended} delegation(s) a restart left without a run"),
        Err(err) => eprintln!("[server] could not report the delegations a restart left without a run: {err:#}"),
    }
    tokio::spawn(hub.clone().run_expiry());
    plugin_host.attach_hub(hub.clone());
    if let Err(err) = plugin_host.start().await {
        eprintln!("[server] the plugins did not start: {err:#}");
    }
    autopilot_server::plugins::ci_responder::poll_loop(plugin_host.clone());
    if let Some(every) = integration_sync::poll_interval(|name| std::env::var(name).ok()) {
        integration_sync::start_polling(database.pool.clone(), &plugin_host, every);
    }
    autopilot_server::domain::mcp_oauth::start_renewing(database.pool.clone());
    hub.recover_turns().await;
    if let Err(err) = autopilot_server::domain::checkout_provisioning::clear(&database.pool).await {
        eprintln!("[server] could not end the Verify steps a restart interrupted: {err}");
    }
    if let Err(err) = autopilot_server::domain::workstream_prepare::prepare_pending(&hub, &database.pool).await {
        eprintln!("[server] could not resume preparing repositories: {err}");
    }
    if let Err(err) = autopilot_server::domain::agent_threads::listen_for_run_ends(&database.url, hub.clone()).await {
        plugin_host.stop().await;
        database.close().await;
        return Err(err).context("listening for the runs agent threads wait on");
    }
    let core = autopilot_server::domain::hosted_commands::Core { db: database.pool.clone(), data_dir: config.data_dir.clone(), host: plugin_host.clone(), hub: Some(hub.clone()) };
    autopilot_server::domain::integration::start_change_sync(core.clone());
    let cleanup = core.clone();
    tokio::spawn(async move {
        match autopilot_server::domain::store::archive_finished_workstreams(&cleanup.db).await {
            Ok(0) => {}
            Ok(count) => println!("[server] archived {count} finished workstream(s)"),
            Err(err) => eprintln!("[server] could not archive finished workstreams: {err:#}"),
        }
        match autopilot_server::domain::signals::settle_merged_before_signals(&cleanup.reach()).await {
            Ok(settled) if settled.is_empty() => {}
            Ok(settled) => println!("[server] settled the review steps of {} merged workstream(s)", settled.len()),
            Err(err) => eprintln!("[server] could not settle the review steps of merged workstreams: {err:#}"),
        }
    });
    autopilot_server::plugins::discovery::start_settling(database.pool.clone());
    let reviews = core.clone();
    autopilot_server::domain::signals::start_dispatch(core);
    tokio::spawn(hub.clone().run_bridge(database.url.clone()));
    tokio::spawn(hub.clone().run_dispatch());
    tokio::spawn(hub.clone().run_upkeep());
    tokio::spawn(autopilot_server::domain::agent_threads::keep_delivering(hub.clone()));
    tokio::spawn(autopilot_server::domain::wakes::run(hub.clone()));
    tokio::spawn(autopilot_server::domain::review_handoffs::run(reviews));
    tokio::spawn(autopilot_server::domain::env_switch::run(hub.clone()));
    tokio::spawn(autopilot_server::domain::device_holds::run(hub.clone()));
    tokio::spawn(autopilot_server::domain::made_devices::run(hub.clone()));
    tokio::spawn(autopilot_server::domain::reach::run(hub.clone()));
    hub.wake();

    let terminals = Arc::new(TerminalManager::default());
    let step_runs = Arc::new(StepRuns::default());
    let state = AppState {
        config: config.clone(),
        db: database.pool.clone(),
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
            plugin_host.stop().await;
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
    let _ = tokio::time::timeout(Duration::from_secs(3), server).await;
    terminals.close_all();
    step_runs.close_all();
    plugin_host.stop().await;
    database.close().await;
    Ok(())
}

async fn prepare_database(database: &Database) -> Result<()> {
    autopilot_server::db::boot_database(&database.pool).await.context("applying the database schema")?;
    let unmoved = autopilot_server::db::unmoved_chat_tables(&database.pool).await?;
    anyhow::ensure!(
        unmoved.is_empty(),
        "this database still has {} from an older build, which only the TypeScript API moved; start it once with a build from before the TypeScript API was removed",
        unmoved.join(", ")
    );
    Ok(())
}

fn main() {
    let repo_root = config::find_repo_root();
    env::load_project_env(repo_root.as_deref());
    let runtime = tokio::runtime::Runtime::new().expect("starting the async runtime");
    if let Err(err) = runtime.block_on(run()) {
        eprintln!("[server] fatal: {err:#}");
        std::process::exit(1);
    }
    runtime.shutdown_timeout(Duration::from_secs(1));
}
