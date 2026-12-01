//! The Autopilot worker.
//!
//! ```text
//! autopilot-worker                         connect to CONTROL_URL and take leases
//! autopilot-worker harnesses [--json]      what this machine has, as the worker sees it
//! autopilot-worker tool …                  the `autopilot` command a run's harness calls
//! autopilot-worker harness-helper <id> …   a command a harness CLI runs back into the worker
//! ```

mod attachments;
mod catalog;
mod checkout;
mod config;
mod control;
mod desktop;
mod detect;
mod forge_access;
mod git_progress;
mod identity;
mod install;
mod instance_lock;
mod instances;
mod lease;
mod logfile;
mod profile_usage;
mod project_files;
mod registry;
mod scripted;
mod self_update;
mod setup;
mod sleep_guard;
mod state;
mod vault;
mod workspace;
mod workspace_exec;
mod investigate;
mod workspace_vault;

use std::sync::Arc;

use autopilot_contracts::harness::HarnessStatus;

fn log(message: &str) {
    logfile::line(message);
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("tool") => autopilot_worker_kit::tools::tool_main(args[1..].to_vec()).await,
        Some("harness-helper") => harness_helper(&args[1..]).await,
        Some("harnesses") => harnesses(args.iter().any(|arg| arg == "--json")).await,
        Some("--help" | "-h" | "help") => {
            println!("usage: autopilot-worker [harnesses [--json] | tool … | harness-helper <id> …]");
            0
        }
        Some(other) => {
            eprintln!("autopilot-worker: unknown command {other}");
            2
        }
        None => serve().await,
    };
    std::process::exit(code);
}

async fn harness_helper(args: &[String]) -> i32 {
    if let Err(err) = registry::load() {
        eprintln!("autopilot-worker: {err:#}");
        return 1;
    }
    let Some(id) = args.first() else {
        eprintln!("autopilot-worker: harness-helper needs a harness id");
        return 2;
    };
    match registry::harness(id) {
        Some(harness) => match harness.helper(&args[1..]).await {
            Some(code) => code,
            None => {
                eprintln!("autopilot-worker: {id} has no helper");
                2
            }
        },
        None => {
            eprintln!("autopilot-worker: unknown harness {id}");
            2
        }
    }
}

/// The same probes the worker runs, on demand: "what does Autopilot see on
/// this machine?" without a control plane.
async fn harnesses(as_json: bool) -> i32 {
    if let Err(err) = registry::load() {
        eprintln!("autopilot-worker: {err:#}");
        return 1;
    }
    let (harnesses, sandbox) = tokio::join!(detect::detect_harnesses(true), autopilot_worker_kit::openshell::detect_openshell(true));
    if as_json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "harnesses": harnesses, "sandbox": sandbox })).unwrap_or_default());
        return 0;
    }
    let width = harnesses.iter().map(|h| h.name.len()).max().unwrap_or(0);
    for harness in &harnesses {
        let mark = match harness.status {
            HarnessStatus::Ready => "ready  ",
            HarnessStatus::Broken => "broken ",
            HarnessStatus::Missing => "missing",
        };
        println!("{mark}  {:width$}  {}{}", harness.name, harness.detail, harness.path.as_ref().map(|p| format!("  ({p})")).unwrap_or_default());
        for other in &harness.others {
            println!("         {:width$}  also: {other}", "");
        }
    }
    println!("\n{}: {}", sandbox.name, sandbox.detail);
    0
}

/// Stop every run, release what the worker holds and exit with `code`.
/// How long a shutdown waits for stopped runs to push what they have.
const SHUTDOWN_PUSH_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

async fn shut_down(shared: &Arc<state::Shared>, code: i32) {
    shared.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    for run in shared.active.lock().unwrap_or_else(|p| p.into_inner()).values() {
        run.cancel.cancel();
    }
    // Each stopped run commits and pushes its work before it leaves `active`, so
    // the run resumes from the branch on whichever computer takes it next.
    let pushed = tokio::time::timeout(SHUTDOWN_PUSH_LIMIT, async {
        while shared.active_count() > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    })
    .await;
    if pushed.is_err() {
        shared.log(&format!("{} run(s) did not finish pushing within {}s; their work stays in this computer's checkouts", shared.active_count(), SHUTDOWN_PUSH_LIMIT.as_secs()));
    }
    shared.sleep.stop();
    // A virtual desktop left running would hold one of the Mac's two macOS guest slots.
    for name in desktop::sweep().await {
        shared.log(&format!("deleted the virtual desktop {name} as the worker stops"));
    }
    // A sandbox left behind keeps a container and its credentials around.
    autopilot_worker_kit::openshell::reap_sandboxes();
    let workspace = shared.workspace.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(workspace) = workspace {
        workspace.close().await;
    }
    std::process::exit(code);
}

/// Ctrl-C, or SIGTERM from a supervisor (Docker, launchd, systemd).
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn serve() -> i32 {
    if let Err(err) = registry::load() {
        log(&format!("could not load the harness plugins: {err:#}"));
        return 1;
    }
    let config = match config::Config::from_env() {
        Ok(config) => config,
        Err(err) => {
            log(&format!("{err:#}"));
            return 1;
        }
    };
    let log_path = config.data_dir.join("worker.log");
    match logfile::open(log_path.clone()) {
        Ok(()) => log(&format!("logging to {}", log_path.display())),
        Err(err) => log(&format!("could not open {}: {err}; logging to stdout only", log_path.display())),
    }
    // Held until the process exits, which is how `shut_down` ends.
    let _instance = match instance_lock::acquire(&config.data_dir) {
        Ok(lock) => lock,
        Err(err) => {
            log(&format!("{err:#}"));
            return 1;
        }
    };
    let identity = match identity::runtime_secret_store().and_then(|store| identity::load_or_create_runtime_identity(&config.runtime_id, store.as_ref())) {
        Ok(identity) => identity,
        Err(err) => {
            log(&format!("could not load the runtime identity: {err:#}"));
            return 1;
        }
    };
    log(&format!("identity fingerprint {}", identity.fingerprint));
    log(&format!("private key stored in {}; only the public key and fingerprint leave this machine", identity.store));
    let machine_id = tokio::task::spawn_blocking(autopilot_platform::machine::machine_id).await.ok().flatten();
    let name = match config.name.clone() {
        Some(name) => name,
        None => tokio::task::spawn_blocking(autopilot_platform::machine::computer_name).await.ok().flatten().unwrap_or_else(control::host_name),
    };
    let opened = match workspace_vault::encryption_mode(std::env::var("AUTOPILOT_WORKSPACE_ENCRYPTION").ok().as_deref()) {
        Ok(mode) => workspace_vault::open_workspace(&config.data_dir, &identity.secret_key, mode, workspace_vault::platform_driver(), &log).await,
        Err(err) => Err(err),
    };
    let opened = match opened {
        Ok(opened) => opened,
        Err(err) => {
            log(&format!("could not open the workspace: {err:#}"));
            return 1;
        }
    };
    let git = workspace::GitTransport { data_dir: opened.root.clone(), control_base: workspace::control_base_from_url(&config.control_url) };
    let shared = Arc::new(state::Shared::new(config, identity, name, machine_id, git));
    *shared.workspace.lock().unwrap_or_else(|p| p.into_inner()) = Some(opened);

    let stopping = shared.clone();
    tokio::spawn(async move {
        stop_signal().await;
        shut_down(&stopping, 0).await;
    });
    if let Some(file) = self_update::update_file() {
        let updating = shared.clone();
        tokio::spawn(async move {
            self_update::idle_with_update(updating.clone(), file).await;
            shut_down(&updating, self_update::UPDATE_EXIT_CODE).await;
        });
    }
    let sweeping = shared.clone();
    tokio::spawn(async move {
        // A worker that crashed left its runs' desktops behind; no run owns them now.
        for name in desktop::sweep().await {
            sweeping.log(&format!("deleted the virtual desktop {name}, left by an earlier worker"));
        }
    });
    control::run(shared).await;
    0
}
