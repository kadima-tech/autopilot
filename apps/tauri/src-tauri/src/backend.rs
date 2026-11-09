//! Owns the local Autopilot stack while the desktop window is open.
//!
//! The Electron shell reused `scripts/dev.mjs` rather than starting three
//! processes itself; this port keeps that decision. The supervisor already
//! knows how to pick a usable Node, restart after an in-app update, and stop
//! its children together. If a complete stack is already running, the app
//! attaches to it instead of starting a second one.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_LOG_LINES: usize = 300;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone)]
pub struct BackendOptions {
    pub root: PathBuf,
    pub api_port: u16,
    pub web_port: u16,
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendStatus {
    /// URL the workbench is served from.
    pub url: String,
    /// False when the app attached to a stack someone else started.
    pub owned: bool,
}

pub struct Backend {
    options: BackendOptions,
    child: Option<Child>,
    logs: Arc<Mutex<Vec<String>>>,
}

impl Backend {
    pub fn new(options: BackendOptions) -> Self {
        Self {
            options,
            child: None,
            logs: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn api_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.options.api_port)
    }

    pub fn web_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.options.web_port)
    }

    pub fn owned(&self) -> bool {
        self.child.is_some()
    }

    pub fn logs(&self) -> Vec<String> {
        lock(&self.logs).clone()
    }

    pub fn logs_tail(&self, count: usize) -> Vec<String> {
        let logs = lock(&self.logs);
        let start = logs.len().saturating_sub(count);
        logs[start..].to_vec()
    }

    fn log(&self, line: impl Into<String>) {
        let line = line.into();
        if line.trim().is_empty() {
            return;
        }
        eprintln!("[tauri] {line}");
        let mut logs = lock(&self.logs);
        logs.push(line);
        if logs.len() > MAX_LOG_LINES {
            let drain = logs.len() - MAX_LOG_LINES;
            logs.drain(0..drain);
        }
    }

    /// Attach to a healthy stack, or start `scripts/dev.mjs` and wait for the
    /// workbench to answer.
    pub fn ensure_running(&mut self) -> Result<BackendStatus, String> {
        self.ensure_running_with_timeout(STARTUP_TIMEOUT)
    }

    pub fn ensure_running_with_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<BackendStatus, String> {
        let web_health = format!("{}/api/health", self.web_url());
        if probe(&web_health) {
            return Ok(BackendStatus {
                url: self.web_url(),
                owned: false,
            });
        }

        // A half-running stack cannot be completed by starting the full
        // supervisor: the API port is already taken and Vite uses strictPort.
        if probe(&format!("{}/api/health", self.api_url())) {
            return Err(format!(
                "The Autopilot API is already running on port {}, but the workbench on port {} is not reachable. Start the full stack with \"pnpm dev\" or stop the stray API process.",
                self.options.api_port, self.options.web_port
            ));
        }

        self.start_dev_stack()?;

        let deadline = Instant::now() + timeout;
        loop {
            if probe(&web_health) {
                return Ok(BackendStatus {
                    url: self.web_url(),
                    owned: true,
                });
            }

            if let Some(status) = self.child_status() {
                return Err(format!(
                    "The backend exited before it became ready ({status}).{}",
                    tail_block(&self.logs_tail(12))
                ));
            }

            if Instant::now() >= deadline {
                return Err(format!(
                    "The backend did not become ready within {}s. Check the desktop log output.{}",
                    timeout.as_secs(),
                    tail_block(&self.logs_tail(20))
                ));
            }

            thread::sleep(Duration::from_millis(400));
        }
    }

    fn child_status(&mut self) -> Option<String> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => Some(format!("{status}")),
            Ok(None) => None,
            Err(error) => Some(format!("could not read process status: {error}")),
        }
    }

    fn start_dev_stack(&mut self) -> Result<(), String> {
        let script = self.options.root.join("scripts/dev.mjs");
        if !script.exists() {
            return Err(format!(
                "Cannot find {}. The desktop app expects an Autopilot checkout; set AUTOPILOT_ROOT to its path.",
                script.display()
            ));
        }

        let node = resolve_node_binary();
        self.log(format!("starting {} {}", node.display(), script.display()));

        let mut command = Command::new(&node);
        command
            .arg(&script)
            .current_dir(&self.options.root)
            .env("PORT", self.options.api_port.to_string())
            .env("WEB_PORT", self.options.web_port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(data_dir) = &self.options.data_dir {
            let absolute = if data_dir.is_absolute() {
                data_dir.clone()
            } else {
                self.options.root.join(data_dir)
            };
            command.env("DATA_DIR", absolute);
        }

        // Finder launches an app with a smaller PATH than a terminal. Put the
        // Node we found at the front so the supervisor finds the same runtime.
        if let Some(parent) = node.parent() {
            let path = env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![parent.to_path_buf()];
            paths.extend(env::split_paths(&path));
            if let Ok(joined) = env::join_paths(paths) {
                command.env("PATH", joined);
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // One signal reaches the supervisor and its api/worker/web
            // children when the window quits.
            command.process_group(0);
        }

        let mut child = command.spawn().map_err(|error| {
            format!(
                "Could not start {}: {error}. Set AUTOPILOT_NODE to a usable Node binary.",
                node.display()
            )
        })?;

        if let Some(stdout) = child.stdout.take() {
            pump(stdout, self.logs.clone(), false);
        }
        if let Some(stderr) = child.stderr.take() {
            pump(stderr, self.logs.clone(), true);
        }

        self.child = Some(child);
        Ok(())
    }

    /// Stop the supervisor and its children. Safe to call more than once.
    pub fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        self.log("stopping backend");

        #[cfg(unix)]
        {
            let pid = child.id() as i32;
            // The process group was created by `process_group(0)`, so a negative
            // pid reaches the whole stack. Ignore ESRCH: already gone is fine.
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child.kill();
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.log("backend stopped");
                    return;
                }
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(50));
                }
                _ => break,
            }
        }

        #[cfg(unix)]
        {
            let pid = child.id() as i32;
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child.kill();
        }
        let _ = child.wait();
        self.log("backend killed");
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn probe(url: &str) -> bool {
    let agent = ureq::AgentBuilder::new().timeout(PROBE_TIMEOUT).build();
    match agent.get(url).call() {
        Ok(response) => (200..300).contains(&response.status()),
        Err(_) => false,
    }
}

fn tail_block(lines: &[String]) -> String {
    if lines.is_empty() {
        String::new()
    } else {
        format!("\n\n{}", lines.join("\n"))
    }
}

fn pump(stream: impl Read + Send + 'static, logs: Arc<Mutex<Vec<String>>>, is_error: bool) {
    thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let line = line.trim_end().to_owned();
            if line.is_empty() {
                continue;
            }
            if is_error {
                eprintln!("[tauri] {line}");
            } else {
                println!("[tauri] {line}");
            }
            let mut logs = lock(&logs);
            logs.push(line);
            if logs.len() > MAX_LOG_LINES {
                let drain = logs.len() - MAX_LOG_LINES;
                logs.drain(0..drain);
            }
        }
    });
}

/// Finder launches a `.app` with a much smaller PATH than a terminal. Prefer a
/// real Node binary instead of assuming the shell's `node` is there.
pub fn resolve_node_binary() -> PathBuf {
    resolve_node_binary_from(env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn resolve_node_binary_from(home: Option<&Path>) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(explicit) = env::var_os("AUTOPILOT_NODE") {
        candidates.push(PathBuf::from(explicit));
    }
    if let Some(npm_node) = env::var_os("npm_node_execpath") {
        candidates.push(PathBuf::from(npm_node));
    }
    if let Some(home) = home {
        candidates.push(home.join(".n/bin/node"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/node"));
    candidates.push(PathBuf::from("/usr/local/bin/node"));
    candidates.push(PathBuf::from("/usr/bin/node"));
    if cfg!(windows) {
        candidates.push(PathBuf::from("C:\\Program Files\\nodejs\\node.exe"));
    }

    for candidate in candidates {
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(if cfg!(windows) { "node.exe" } else { "node" })
}

/// The checkout that contains `scripts/dev.mjs`, or a readable error.
pub fn find_root(resource_dir: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(explicit) = env::var_os("AUTOPILOT_ROOT") {
        let candidate = PathBuf::from(explicit);
        if is_checkout(&candidate) {
            return Ok(candidate);
        }
        return Err(format!(
            "AUTOPILOT_ROOT points at {}, but it does not contain scripts/dev.mjs.",
            candidate.display()
        ));
    }

    if let Some(resource_dir) = resource_dir {
        if let Some(root) = read_packaged_root(resource_dir) {
            if is_checkout(&root) {
                return Ok(root);
            }
        }
    }

    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(current) = env::current_dir() {
        starts.push(current);
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            starts.push(parent.to_path_buf());
        }
    }
    starts.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));

    for start in starts {
        for ancestor in start.ancestors() {
            if is_checkout(ancestor) {
                return Ok(ancestor.to_path_buf());
            }
        }
    }

    Err(
        "The Autopilot checkout could not be found. Set AUTOPILOT_ROOT to the directory containing scripts/dev.mjs."
            .to_owned(),
    )
}

fn is_checkout(path: &Path) -> bool {
    path.join("scripts/dev.mjs").is_file() && path.join("package.json").is_file()
}

fn read_packaged_root(resource_dir: &Path) -> Option<PathBuf> {
    let config = resource_dir.join("app-config.json");
    let text = fs::read_to_string(config).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("root")
        .and_then(|root| root.as_str())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessors_use_the_configured_ports() {
        let backend = Backend::new(BackendOptions {
            root: PathBuf::from("/tmp/autopilot"),
            api_port: 3011,
            web_port: 5181,
            data_dir: None,
        });
        assert_eq!(backend.api_url(), "http://127.0.0.1:3011");
        assert_eq!(backend.web_url(), "http://127.0.0.1:5181");
        assert!(!backend.owned());
    }

    #[test]
    fn checkout_detection_requires_the_dev_script_and_package() {
        let root = std::env::temp_dir().join(format!("autopilot-root-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("scripts")).expect("scripts dir");
        assert!(!is_checkout(&root));
        fs::write(root.join("package.json"), "{}").expect("package");
        assert!(!is_checkout(&root));
        fs::write(root.join("scripts/dev.mjs"), "").expect("dev script");
        assert!(is_checkout(&root));
        let _ = fs::remove_dir_all(&root);
    }
}
