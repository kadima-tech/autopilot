//! The TypeScript API, while routes are still moving here.
//!
//! This server owns the public port and the database. Every request it has no
//! route for is forwarded (see `proxy`) to the TypeScript API, which it starts
//! on a private loopback port with the shared database's URL and restarts if
//! it dies. When the last route has moved, this module and `apps/api` go.
//! With `AUTOPILOT_LEGACY=off` nothing is started and every forward is
//! refused (`Legacy::is_off`).

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use axum::body::Body;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use tokio::process::{Child, Command};
use tokio::sync::Notify;

use crate::config::{Config, LegacyConfig};
use crate::domain::worker_hub::LINK_TOKEN_ENV;
use crate::plugin_host::{PluginLink, PLUGIN_LINK_TOKEN_ENV, PLUGIN_LINK_URL_ENV};

/// The schema boot of a large install can take a while; a stuck one should still fail.
const START_TIMEOUT: Duration = Duration::from_secs(180);

pub struct Legacy {
    /// `http://127.0.0.1:<port>`.
    pub base_url: String,
    /// `127.0.0.1:<port>`, for upgraded (WebSocket) connections.
    pub authority: String,
    pub client: Client<HttpConnector, Body>,
    child_pid: AtomicI32,
    stopping: AtomicBool,
    exited: Notify,
    off: bool,
}

/// A free loopback port other than `taken`: the server's own port is chosen
/// the same way by whoever started it, so the OS can hand the same one out.
fn free_port(taken: u16) -> Result<u16> {
    loop {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").context("finding a free loopback port")?;
        let port = listener.local_addr()?.port();
        if port != taken {
            return Ok(port);
        }
    }
}

/// `node --import <tsx loader> apps/api/src/<file>`: how every TypeScript
/// program this server still needs is run. `None` when the API is not spawned
/// from a checkout. tsx's CLI would add a second Node process (about 50 MB) to
/// a memory-capped container.
pub fn typescript_command(config: &Config, file: &str) -> Option<Command> {
    let LegacyConfig::Spawn { node, entry, .. } = &config.legacy else { return None };
    let root = config.repo_root.as_ref()?;
    let loader = url::Url::from_file_path(root.join("node_modules/tsx/dist/loader.mjs")).ok()?;
    let mut command = Command::new(node);
    command.arg("--import").arg(loader.as_str()).arg(entry.parent()?.join(file));
    Some(command)
}

struct Launch {
    command: std::sync::Mutex<Command>,
    port: u16,
}

impl Launch {
    fn spawn(&self) -> Result<Child> {
        let mut command = self.command.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        command
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            // Its own process group: a Ctrl-C in the terminal reaches this
            // server, which stops the API in order instead of racing it.
            .process_group(0)
            .kill_on_drop(true);
        command.spawn().with_context(|| format!("starting the TypeScript API ({:?})", command.as_std()))
    }
}

impl Legacy {
    fn new(port: u16) -> Legacy {
        let client = Client::builder(TokioExecutor::new()).build_http();
        Legacy {
            base_url: format!("http://127.0.0.1:{port}"),
            authority: format!("127.0.0.1:{port}"),
            client,
            child_pid: AtomicI32::new(0),
            stopping: AtomicBool::new(false),
            exited: Notify::new(),
            off: false,
        }
    }

    /// No TypeScript API is running (`AUTOPILOT_LEGACY=off`).
    pub fn is_off(&self) -> bool {
        self.off
    }

    /// Start (or attach to) the TypeScript API and wait until it answers.
    /// `hub_link` is the secret its worker hub accepts this server's link with
    /// (`AUTOPILOT_WORKER_HUB=rust`); without one it serves `/api/worker` itself.
    /// `plugin_link` is where its copy of the plugin runtime reaches the
    /// installed plugins' processes this server runs (`AUTOPILOT_PLUGIN_HOST=rust`).
    pub async fn start(config: &Config, database_url: &str, hub_link: Option<&str>, plugin_link: Option<&PluginLink>) -> Result<Arc<Legacy>> {
        if config.legacy_off {
            return Ok(Arc::new(Legacy { off: true, ..Legacy::new(0) }));
        }
        let port = match &config.legacy {
            LegacyConfig::External { url } => {
                let authority = url.trim_start_matches("http://").to_string();
                let mut legacy = Legacy::new(0);
                legacy.base_url = url.clone();
                legacy.authority = authority;
                let legacy = Arc::new(legacy);
                legacy.wait_healthy(None).await?;
                return Ok(legacy);
            }
            LegacyConfig::Spawn { port, .. } => port.map_or_else(|| free_port(config.port), Ok)?,
        };
        let mut command = typescript_command(config, "server.ts").context("the TypeScript API needs its checkout")?;
        command.envs([
                ("PORT".to_string(), port.to_string()),
                ("AUTOPILOT_HOST".to_string(), "127.0.0.1".to_string()),
                ("DATABASE_URL".to_string(), database_url.to_string()),
                ("DATA_DIR".to_string(), config.data_dir.display().to_string()),
                // Runs and tools reach the control plane through this server.
                ("AUTOPILOT_API_URL".to_string(), config.public_url.clone()),
                // It stops itself when this server is gone, even after a SIGKILL.
                ("AUTOPILOT_SUPERVISOR_PID".to_string(), std::process::id().to_string()),
                ("AUTOPILOT_STREAM".to_string(), config.stream.as_str().to_string()),
                ("AUTOPILOT_PLUGIN_HOST".to_string(), config.plugin_host.as_str().to_string()),
            ]);
        match hub_link {
            Some(token) => command.env(LINK_TOKEN_ENV, token),
            None => command.env_remove(LINK_TOKEN_ENV),
        };
        match plugin_link {
            Some(link) => command.env(PLUGIN_LINK_URL_ENV, &link.url).env(PLUGIN_LINK_TOKEN_ENV, &link.token),
            None => command.env_remove(PLUGIN_LINK_URL_ENV).env_remove(PLUGIN_LINK_TOKEN_ENV),
        };
        let launch = Launch { command: std::sync::Mutex::new(command), port };
        let legacy = Arc::new(Legacy::new(launch.port));
        let child = launch.spawn()?;
        legacy.child_pid.store(child.id().map_or(0, |id| id as i32), Ordering::SeqCst);
        let supervisor = legacy.clone();
        tokio::spawn(async move { supervisor.supervise(launch, child).await });
        legacy.wait_healthy(Some(START_TIMEOUT)).await?;
        Ok(legacy)
    }

    /// Restart the API whenever it exits, unless this server is stopping.
    async fn supervise(self: Arc<Legacy>, launch: Launch, mut child: Child) {
        loop {
            let status = child.wait().await;
            self.child_pid.store(0, Ordering::SeqCst);
            self.exited.notify_waiters();
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            eprintln!(
                "[server] the TypeScript API exited ({}); restarting it",
                status.map_or_else(|err| err.to_string(), |s| s.to_string())
            );
            tokio::time::sleep(Duration::from_secs(1)).await;
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            match launch.spawn() {
                Ok(next) => {
                    self.child_pid.store(next.id().map_or(0, |id| id as i32), Ordering::SeqCst);
                    child = next;
                }
                Err(err) => {
                    eprintln!("[server] {err:#}");
                    return;
                }
            }
        }
    }

    async fn wait_healthy(&self, timeout: Option<Duration>) -> Result<()> {
        let deadline = Instant::now() + timeout.unwrap_or(Duration::from_secs(30));
        let uri: http::Uri = format!("{}/api/health", self.base_url).parse()?;
        loop {
            let request = http::Request::get(uri.clone()).body(Body::empty())?;
            if let Ok(response) = self.client.request(request).await {
                if response.status().is_success() {
                    return Ok(());
                }
            }
            if timeout.is_some() && self.child_pid.load(Ordering::SeqCst) == 0 {
                bail!("the TypeScript API exited before it became healthy; see the [api] lines above");
            }
            if Instant::now() > deadline {
                bail!("the TypeScript API at {} did not become healthy in time", self.base_url);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Ask the API to shut down and wait for it, then make sure it is gone.
    pub async fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        // Created first: it hears an exit that lands between here and the signal.
        let exited = self.exited.notified();
        let pid = self.child_pid.load(Ordering::SeqCst);
        if pid <= 0 {
            return;
        }
        // SAFETY: plain signal delivery to the child we started.
        unsafe { libc::kill(pid, libc::SIGTERM) };
        if tokio::time::timeout(Duration::from_secs(5), exited).await.is_err() {
            eprintln!("[server] the TypeScript API did not stop in time; killing it");
            // SAFETY: as above.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::auth::AuthConfig;
    use crate::config::{PluginHostMode, StreamMode, WorkerHubMode};

    #[test]
    fn the_typescript_api_runs_in_one_node_process() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let config = Config {
            data_dir: PathBuf::from("/tmp/unused"),
            port: 0,
            host: "127.0.0.1".into(),
            database_url: None,
            auth: AuthConfig::default(),
            public_url: "http://127.0.0.1:0".into(),
            repo_root: Some(root.clone()),
            legacy: LegacyConfig::Spawn {
                node: PathBuf::from("node"),
                entry: root.join("apps/api/src/server.ts"),
                port: None,
            },
            parity: false,
            worker_hub: WorkerHubMode::TypeScript,
            stream: StreamMode::TypeScript,
            plugin_host: PluginHostMode::TypeScript,
            legacy_off: false,
        };
        let command = typescript_command(&config, "maintenance.ts").unwrap();
        let args: Vec<String> = command.as_std().get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        let loader = root.join("node_modules/tsx/dist/loader.mjs");
        assert_eq!(
            args,
            [
                "--import".to_string(),
                url::Url::from_file_path(&loader).unwrap().to_string(),
                root.join("apps/api/src/maintenance.ts").display().to_string(),
            ]
        );
        if root.join("node_modules/tsx").exists() {
            assert!(loader.is_file(), "tsx no longer ships {}", loader.display());
        }
    }
}
