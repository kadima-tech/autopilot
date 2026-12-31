mod ap_setup;
mod attachments;
mod catalog;
mod checkout;
mod completions;
mod config;
mod control;
mod credential_files;
mod desktop;
mod detect;
mod devices;
mod download;
mod engines;
mod forge_access;
mod git_progress;
mod guarded;
mod handoff;
mod identity;
mod install;
mod instance_lock;
mod instances;
mod lease;
mod logfile;
#[cfg(test)]
mod mcp_live;
mod opening;
mod phones;
mod profile_usage;
mod project_files;
mod reach;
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
        Some("tool") if args.get(1).map(String::as_str) == Some("setup") => ap_setup::run().await,
        Some("tool") => {
            autopilot_worker_kit::tools::ap::use_runtime_secret(identity::load_runtime_secret);
            autopilot_worker_kit::tools::tool_main(args[1..].to_vec()).await
        }
        Some("harness-helper") => harness_helper(&args[1..]).await,
        Some("harnesses") => harnesses(args.iter().any(|arg| arg == "--json")).await,
        #[cfg(unix)]
        Some("device") => serve(true).await,
        #[cfg(unix)]
        Some("device-link") => match config::Config::from_env() {
            Ok(config) => devices::link::pipe_to_worker(&config.data_dir).await,
            Err(_) => 1,
        },
        #[cfg(target_os = "linux")]
        Some(engines::firecracker::guest::FIRST) => engines::firecracker::guest::first(),
        #[cfg(target_os = "linux")]
        Some(engines::firecracker::guest::AGENT) => engines::firecracker::guest::agent().await,
        #[cfg(target_os = "linux")]
        Some(engines::firecracker::machine::KEEP) if args.len() == 3 => engines::firecracker::machine::keep(args[1].as_ref(), args[2].as_ref()).await,
        #[cfg(target_os = "linux")]
        Some(engines::firecracker::machine::EXEC) if args.len() > 2 => engines::firecracker::machine::exec_in(args[1].as_ref(), args[2..].to_vec()).await,
        Some("--help" | "-h" | "help") => {
            println!("usage: autopilot-worker [harnesses [--json] | tool … | harness-helper <id> …]");
            0
        }
        Some(other) => {
            eprintln!("autopilot-worker: unknown command {other}");
            2
        }
        None => serve(false).await,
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

async fn harnesses(as_json: bool) -> i32 {
    if let Err(err) = registry::load() {
        eprintln!("autopilot-worker: {err:#}");
        return 1;
    }
    let harnesses = detect::detect_harnesses(true).await;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "harnesses": harnesses })).unwrap_or_default());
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
    0
}

const SHUTDOWN_PUSH_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
const SHUTDOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(90);

async fn shut_down(shared: &Arc<state::Shared>, code: i32) {
    if !shared.begin_stopping() {
        return std::future::pending().await;
    }
    exit_by_deadline(SHUTDOWN_DEADLINE, code, release(shared)).await;
}

async fn exit_by_deadline(deadline: std::time::Duration, code: i32, steps: impl std::future::Future<Output = ()>) -> ! {
    std::thread::spawn(move || {
        std::thread::sleep(deadline);
        log(&format!("shutdown did not finish within {}s; exiting anyway", deadline.as_secs_f32()));
        std::process::exit(code);
    });
    steps.await;
    std::process::exit(code);
}

async fn release(shared: &Arc<state::Shared>) {
    for run in shared.active.lock().unwrap_or_else(|p| p.into_inner()).values() {
        run.cancel.cancel();
    }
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
    let (desktops, services, ()) = tokio::join!(desktop::sweep(), services::sweep(), devices::stop(shared));
    for name in desktops {
        shared.log(&format!("deleted the virtual desktop {name} as the worker stops"));
    }
    for name in services {
        shared.log(&format!("stopped the project service {name} as the worker stops"));
    }
    let workspace = shared.workspace.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(workspace) = workspace {
        workspace.close().await;
    }
}

async fn host_of(config: &config::Config) -> anyhow::Result<Option<Arc<devices::link::HostLink>>> {
    #[cfg(unix)]
    return devices::link::listen(&config.data_dir, &config.control_url).await.map(Some);
    #[cfg(not(unix))]
    anyhow::bail!("{} cannot be in a device", config.runtime_id)
}

const EXIT_WITH_PARENT_ENV: &str = "AUTOPILOT_WORKER_EXIT_WITH_PARENT";

async fn parent_gone(mut input: impl tokio::io::AsyncRead + Unpin) {
    use tokio::io::AsyncReadExt;
    let mut buffer = [0u8; 256];
    while matches!(input.read(&mut buffer).await, Ok(read) if read > 0) {}
}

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

/// `made` is true inside a device that a host made.
async fn serve(made: bool) -> i32 {
    if let Err(err) = registry::load() {
        log(&format!("could not load the harness plugins: {err:#}"));
        return 1;
    }
    let config = match if made { config::Config::of_device() } else { config::Config::from_env() } {
        Ok(config) => config,
        Err(err) => {
            log(&format!("{err:#}"));
            return 1;
        }
    };
    if made {
        autopilot_worker_kit::probes::be_patient();
    }
    let log_path = config.data_dir.join("worker.log");
    match logfile::open(log_path.clone()) {
        Ok(()) => log(&format!("logging to {}", log_path.display())),
        Err(err) => log(&format!("could not open {}: {err}; logging to stdout only", log_path.display())),
    }
    if autopilot_worker_kit::env::var("AUTOPILOT_OPENSHELL").is_some() {
        log("AUTOPILOT_OPENSHELL does nothing: runs start on this computer itself. For a computer of its own, add `isolated` to the needs in a project's playbook");
    }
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
    let host = if made { host_of(&config).await } else { Ok(None) };
    let host = match host {
        Ok(host) => host,
        Err(err) => {
            log(&format!("could not wait for the computer that made this device: {err:#}"));
            return 1;
        }
    };
    let git = workspace::GitTransport { data_dir: opened.root.clone(), control_base: workspace::control_base_from_url(&config.control_url) };
    let mut shared = state::Shared::new(config, identity, name, machine_id, git);
    shared.host = host;
    let shared = Arc::new(shared);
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
    desktop::restore(&shared.config.data_dir);
    let sweeping = shared.clone();
    tokio::spawn(async move {
        for name in desktop::sweep().await {
            sweeping.log(&format!("deleted the virtual desktop {name}, left by an earlier worker"));
        }
        for name in services::sweep().await {
            sweeping.log(&format!("stopped the project service {name}, left running by an earlier worker"));
        }
    });
    if !made || cfg!(target_os = "macos") {
        phones::watch(shared.clone());
    }
    if !made {
        devices::watch(shared.clone());
    }
    control::run(shared).await;
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const ROLE_ENV: &str = "AUTOPILOT_WORKER_TEST_ROLE";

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
            Some("pending") => runtime().block_on(exit_by_deadline(Duration::from_millis(300), 7, std::future::pending())),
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
        // SAFETY: signal 0 only checks that the process exists.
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
