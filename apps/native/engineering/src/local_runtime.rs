//! Start this computer's runtime with the app: the worker shipped beside the
//! app's executable runs as its child against the same control plane, is
//! started again when it stops, and is stopped when the app quits. The rules
//! are in `autopilot_shared::local_runtime`.

use autopilot_shared::api::ApiClient;
use autopilot_shared::bug_report::Here;
use autopilot_shared::local_runtime as rules;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    child: Option<Child>,
    stopping: bool,
}

/// The app's runtime while it is supervised; [`LocalRuntime::stop`] ends it.
#[derive(Clone)]
pub struct LocalRuntime {
    state: Arc<Mutex<State>>,
}

fn log(message: &str) {
    eprintln!("[native] {message}");
}

/// Start supervising the shipped worker, or `None` (with the reason logged)
/// when this app does not run one.
pub fn start(api: &str, token: Option<&str>, harness: bool) -> Option<LocalRuntime> {
    let setting = std::env::var(rules::LOCAL_WORKER_ENV).ok();
    let launched = autopilot_shared::local_plugins::launched_by_script();
    if let Some(reason) = rules::skip_reason(setting.as_deref(), launched, harness) {
        log(&format!("not starting this computer's runtime: {reason}"));
        return None;
    }
    let worker = std::env::current_exe()
        .ok()
        .and_then(|exe| rules::bundled_worker(&exe))
        .filter(|worker| worker.is_file())?;
    let api = api.to_owned();
    let token = token.map(str::to_owned);
    let forced = rules::forced(setting.as_deref());
    let runtime = LocalRuntime {
        state: Arc::default(),
    };
    let supervised = runtime.clone();
    std::thread::Builder::new()
        .name("local-runtime".into())
        .spawn(move || supervised.supervise(&worker, &api, token.as_deref(), forced))
        .inspect_err(|error| {
            log(&format!(
                "could not supervise this computer's runtime: {error}"
            ))
        })
        .ok()?;
    Some(runtime)
}

fn another_worker_running() -> bool {
    Command::new("ps")
        .args(["-axo", "comm="])
        .stderr(Stdio::null())
        .output()
        .map(|out| rules::worker_running(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or(false)
}

/// Whether the app's control plane lists this computer online; `None` when
/// it could not be asked.
fn online_here(api: &str, token: Option<&str>) -> Option<bool> {
    let client =
        ApiClient::with_timeout(api, Duration::from_secs(10)).with_token(token.map(str::to_owned));
    let runtimes = client
        .runtimes()
        .inspect_err(|error| {
            log(&format!(
                "could not ask {api} whether this computer is online: {error}"
            ))
        })
        .ok()?;
    Some(rules::online_here(&Here::detect(), &runtimes))
}

/// What the app found about other workers on this computer.
enum Other {
    /// None runs here.
    None,
    /// One runs here and serves the app's control plane.
    Serving,
    /// One runs here, but the app's control plane does not see this computer.
    Unseen,
}

fn other_worker(api: &str, token: Option<&str>) -> Other {
    if !another_worker_running() {
        return Other::None;
    }
    if rules::another_worker_serves(true, online_here(api, token)) {
        Other::Serving
    } else {
        Other::Unseen
    }
}

/// The user's login-shell `PATH`: an app opened from the Finder gets a bare
/// one, and the harness CLIs (and the node they run on) live on the user's.
fn login_shell_path() -> Option<String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_owned());
    let mut child = Command::new(shell)
        .args(["-ilc", &rules::path_probe()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut output = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut()?, &mut output).ok()?;
    rules::parse_path_probe(&output)
}

impl LocalRuntime {
    fn stopping(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stopping
    }

    fn supervise(&self, worker: &Path, api: &str, token: Option<&str>, forced: bool) {
        let path = login_shell_path();
        let env = rules::worker_env(
            api,
            token,
            option_env!("AUTOPILOT_COMMIT"),
            path.as_deref(),
            |key| std::env::var(key).ok(),
        );
        let mut failures = 0u32;
        let mut waiting_logged = false;
        let mut unseen_waited = false;
        while !self.stopping() {
            if !forced {
                match other_worker(api, token) {
                    Other::Serving => {
                        if !waiting_logged {
                            log(&format!(
                                "a worker already serves this computer on {api}; the app starts none while it does"
                            ));
                            waiting_logged = true;
                        }
                        unseen_waited = false;
                        std::thread::sleep(rules::RECHECK);
                        continue;
                    }
                    Other::Unseen if !unseen_waited => {
                        log(&format!(
                            "a worker runs on this computer but {api} lists this computer offline; starting this computer's runtime unless it connects within {}s",
                            rules::CONNECT_GRACE.as_secs()
                        ));
                        unseen_waited = true;
                        std::thread::sleep(rules::CONNECT_GRACE);
                        continue;
                    }
                    Other::Unseen | Other::None => {}
                }
            }
            waiting_logged = false;
            unseen_waited = false;
            let started = Instant::now();
            let Some(exited) = self.run_once(worker, api, &env) else {
                return;
            };
            if self.stopping() {
                return;
            }
            failures = if rules::ran_long_enough(started.elapsed()) {
                1
            } else {
                failures + 1
            };
            let delay = rules::restart_delay(failures);
            log(&format!(
                "this computer's runtime stopped ({exited}); starting it again in {}s",
                delay.as_secs()
            ));
            std::thread::sleep(delay);
        }
    }

    /// Run the worker until it exits; `None` when it could not be started.
    fn run_once(&self, worker: &Path, api: &str, env: &[(String, String)]) -> Option<String> {
        let mut command = Command::new(worker);
        command.envs(env.iter().cloned()).stdin(Stdio::null());
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.stopping {
                return None;
            }
            match command.spawn() {
                Ok(child) => {
                    log(&format!(
                        "started this computer's runtime (pid {}) against {api}",
                        child.id()
                    ));
                    state.child = Some(child);
                }
                Err(error) => {
                    log(&format!(
                        "could not start this computer's runtime {}: {error}",
                        worker.display()
                    ));
                    return None;
                }
            }
        }
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(child) = state.child.as_mut() else {
                return Some("stopped".into());
            };
            match child.try_wait() {
                Ok(Some(status)) => {
                    state.child = None;
                    return Some(status.to_string());
                }
                Ok(None) => {}
                Err(error) => {
                    state.child = None;
                    return Some(error.to_string());
                }
            }
        }
    }

    /// Stop the worker, giving it [`rules::STOP_GRACE`] to release its runs,
    /// so a relaunched app finds no worker left behind.
    pub fn stop(&self) {
        let child = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.stopping = true;
            state.child.take()
        };
        let Some(mut child) = child else { return };
        rules::terminate(&mut child);
        let deadline = Instant::now() + rules::STOP_GRACE;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
