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
mod credential_files;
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
mod services;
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

/// How long a shutdown waits for stopped runs to push what they have.
const SHUTDOWN_PUSH_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
/// The whole shutdown, push wait and cleanup together. Past it the process
/// exits anyway: a step that hangs must not keep a worker alive.
const SHUTDOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(90);

/// Stop every run, release what the worker holds and exit with `code`, by
/// `SHUTDOWN_DEADLINE` at the latest.
async fn shut_down(shared: &Arc<state::Shared>, code: i32) {
    if !shared.begin_stopping() {
        // Another stop (a signal, an update, the parent leaving) is already
        // running and ends the process.
        return std::future::pending().await;
    }
    exit_by_deadline(SHUTDOWN_DEADLINE, code, release(shared)).await;
}

/// Run `steps`, then exit with `code`; if they have not finished when
/// `deadline` passes, exit with `code` anyway. The deadline is kept on its own
/// thread so a step that blocks the async runtime cannot hold it off.
async fn exit_by_deadline(deadline: std::time::Duration, code: i32, steps: impl std::future::Future<Output = ()>) -> ! {
    std::thread::spawn(move || {
        std::thread::sleep(deadline);
        log(&format!("shutdown did not finish within {}s; exiting anyway", deadline.as_secs_f32()));
        std::process::exit(code);
    });
    steps.await;
    std::process::exit(code);
}

/// What a stopping worker does before it exits. `begin_stopping` has already
/// closed the control plane connection, so no new lease arrives meanwhile.
async fn release(shared: &Arc<state::Shared>) {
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
    // A project's services hold memory for runs that are gone; their data stays for the next.
    for name in services::sweep().await {
        shared.log(&format!("stopped the project service {name} as the worker stops"));
    }
    // A sandbox left behind keeps a container and its credentials around.
    autopilot_worker_kit::openshell::reap_sandboxes();
    let workspace = shared.workspace.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(workspace) = workspace {
        workspace.close().await;
    }
}

/// Set by a supervisor that holds the write end of this worker's stdin (as
/// `scripts/dev.mjs` does): stdin reaching end-of-file means it has gone,
/// however it went, and the worker stops with it instead of outliving it.
const EXIT_WITH_PARENT_ENV: &str = "AUTOPILOT_WORKER_EXIT_WITH_PARENT";

/// Resolves when `input` reaches end-of-file (or fails): the process holding
/// its other end has exited.
async fn parent_gone(mut input: impl tokio::io::AsyncRead + Unpin) {
    use tokio::io::AsyncReadExt;
    let mut buffer = [0u8; 256];
    while matches!(input.read(&mut buffer).await, Ok(read) if read > 0) {}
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
    if autopilot_worker_kit::env::var(EXIT_WITH_PARENT_ENV).as_deref() == Some("1") {
        let orphaned = shared.clone();
        tokio::spawn(async move {
            parent_gone(tokio::io::stdin()).await;
            orphaned.log("the process that started this worker has exited; stopping");
            shut_down(&orphaned, 0).await;
        });
    }
    if let Some(file) = self_update::update_file() {
        let updating = shared.clone();
        tokio::spawn(async move {
            self_update::idle_with_update(updating.clone(), file).await;
            shut_down(&updating, self_update::UPDATE_EXIT_CODE).await;
        });
    }
    let reporting = shared.clone();
    services::init(&shared.config.data_dir, move |view| {
        if let Ok(value) = serde_json::to_value(autopilot_contracts::worker::WorkerToControl::ServicesReport(view)) {
            reporting.send(value);
        }
    });
    let sweeping = shared.clone();
    tokio::spawn(async move {
        // A worker that crashed left its runs' desktops behind; no run owns them now.
        for name in desktop::sweep().await {
            sweeping.log(&format!("deleted the virtual desktop {name}, left by an earlier worker"));
        }
        // No run holds a project's service yet, so one an earlier worker left running is stopped.
        for name in services::sweep().await {
            sweeping.log(&format!("stopped the project service {name}, left running by an earlier worker"));
        }
    });
    control::run(shared).await;
    // The connection closes only once the worker is stopping; `shut_down`
    // ends the process.
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// Which role a re-run of this test binary plays.
    const ROLE_ENV: &str = "AUTOPILOT_WORKER_TEST_ROLE";

    /// This test binary again, running only `test` with `role` set.
    fn this_test_again(test: &str, role: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", test, "--nocapture", "--test-threads=1"]).env(ROLE_ENV, role);
        command
    }

    fn role() -> Option<String> {
        std::env::var(ROLE_ENV).ok()
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    #[test]
    fn a_stuck_shutdown_still_exits_by_its_deadline() {
        const TEST: &str = "tests::a_stuck_shutdown_still_exits_by_its_deadline";
        match role().as_deref() {
            // A step that never finishes.
            Some("pending") => runtime().block_on(exit_by_deadline(Duration::from_millis(300), 7, std::future::pending())),
            // A step that blocks the only runtime thread, so no timer on it could fire.
            Some("blocking") => runtime().block_on(exit_by_deadline(Duration::from_millis(300), 7, async { std::thread::sleep(Duration::from_secs(600)) })),
            _ => {
                for stuck in ["pending", "blocking"] {
                    let started = Instant::now();
                    let status = this_test_again(TEST, stuck).stdout(Stdio::null()).status().unwrap();
                    assert_eq!(status.code(), Some(7), "{stuck}");
                    assert!(started.elapsed() < Duration::from_secs(20), "{stuck} took {:?}", started.elapsed());
                }
            }
        }
    }

    #[test]
    fn a_shutdown_that_finishes_exits_without_waiting_for_the_deadline() {
        const TEST: &str = "tests::a_shutdown_that_finishes_exits_without_waiting_for_the_deadline";
        if role().as_deref() == Some("done") {
            runtime().block_on(exit_by_deadline(Duration::from_secs(600), 3, async {}));
        }
        let started = Instant::now();
        let status = this_test_again(TEST, "done").stdout(Stdio::null()).status().unwrap();
        assert_eq!(status.code(), Some(3));
        assert!(started.elapsed() < Duration::from_secs(20), "took {:?}", started.elapsed());
    }

    #[tokio::test]
    async fn the_parent_is_gone_once_its_pipe_closes() {
        let (parent, child) = tokio::io::duplex(64);
        let mut gone = Box::pin(parent_gone(child));
        assert!(tokio::time::timeout(Duration::from_millis(200), &mut gone).await.is_err(), "gone while the parent holds the pipe");
        drop(parent);
        tokio::time::timeout(Duration::from_secs(5), gone).await.expect("not gone after the parent closed the pipe");
    }

    /// As under `scripts/dev.mjs`: a supervisor holds the worker's stdin and is
    /// SIGKILLed (as a launchd kickstart can), and the worker must not survive it.
    #[cfg(unix)]
    #[test]
    fn a_worker_exits_when_its_parent_is_killed() {
        const TEST: &str = "tests::a_worker_exits_when_its_parent_is_killed";
        match role().as_deref() {
            Some("worker") => {
                runtime().block_on(parent_gone(tokio::io::stdin()));
                std::process::exit(0);
            }
            Some("supervisor") => {
                let worker = this_test_again(TEST, "worker").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
                println!("worker pid {}", worker.id());
                // Hold the pipe until killed.
                std::thread::sleep(Duration::from_secs(600));
                std::process::exit(0);
            }
            _ => {}
        }
        let mut supervisor = this_test_again(TEST, "supervisor").stdout(Stdio::piped()).spawn().unwrap();
        let output = std::io::BufReader::new(supervisor.stdout.take().unwrap());
        let worker: libc::pid_t = std::io::BufRead::lines(output)
            .map_while(Result::ok)
            .find_map(|line| line.split("worker pid ").nth(1).map(|pid| pid.trim().to_owned()))
            .expect("the supervisor named no worker")
            .parse()
            .unwrap();
        let alive = || unsafe { libc::kill(worker, 0) } == 0;
        std::thread::sleep(Duration::from_millis(300));
        assert!(alive(), "the worker exited while its supervisor was alive");
        supervisor.kill().unwrap();
        supervisor.wait().unwrap();
        let started = Instant::now();
        while alive() {
            assert!(started.elapsed() < Duration::from_secs(10), "the worker outlived its killed supervisor");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
