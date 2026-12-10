//! What the connection, the lease runners and the rescans share.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::identity::RuntimeIdentity;
use crate::sleep_guard::SleepGuard;
use crate::workspace::GitTransport;

/// The vault key unwrapped from the last `hello.ok`, for this connection only.
#[derive(Default)]
pub struct VaultKey {
    pub key: Option<String>,
    /// Why the last unwrap failed, for an actionable lease error.
    pub error: Option<String>,
}

/// A random per-process id. Long enough to avoid collisions, short enough to log.
fn new_incarnation() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        // A failed RNG must not make the worker unusable; the pid and clock
        // still distinguish this process from a previous one.
        return format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A turn this process is running, filed under its lease id: after an
/// outage the same run can be granted again while its old turn still runs.
pub struct ActiveRun {
    pub cancel: CancellationToken,
    pub run_id: String,
    pub workstream_id: String,
}

/// What a run in flight lends to requests about its checkout
/// (`credential.file.write`): where it is, and the run's redactor.
#[derive(Clone)]
pub struct RunCheckout {
    pub run_id: String,
    pub worktree: std::path::PathBuf,
    /// Hides a value from everything the run reports from now on.
    pub redact: Arc<dyn Fn(&str) + Send + Sync>,
}

pub struct Shared {
    pub config: Config,
    pub identity: RuntimeIdentity,
    pub name: String,
    pub machine_id: Option<String>,
    /// A new id for this process; a restarted worker must not adopt old leases.
    pub incarnation: String,
    pub git: GitTransport,
    /// What the connected control plane speaks; a run that outlives a
    /// reconnect follows the new one.
    pub protocol: AtomicI64,
    pub vault: Mutex<VaultKey>,
    /// The turns in flight, by lease id.
    pub active: Mutex<HashMap<String, ActiveRun>>,
    /// The checkouts of the turns in flight, by lease id, once prepared.
    pub checkouts: Mutex<HashMap<String, RunCheckout>>,
    /// The worker is shutting down: runs push what they have and leave the
    /// control plane to resume them, instead of reporting themselves cancelled.
    stopping: std::sync::atomic::AtomicBool,
    /// Cancelled with `stopping`: the connection closes on it, so the control
    /// plane stops leasing to this worker the moment it begins to stop.
    stop: CancellationToken,
    pub sleep: SleepGuard,
    /// The (possibly encrypted) workspace checkouts live in; taken on revocation.
    pub workspace: Mutex<Option<crate::workspace_vault::OpenWorkspace>>,
    /// The configured accounts whose allowance this runtime reads.
    pub usage: crate::profile_usage::ProfileUsage,
    outbox: Mutex<Option<mpsc::UnboundedSender<String>>>,
}

impl Shared {
    pub fn new(config: Config, identity: RuntimeIdentity, name: String, machine_id: Option<String>, git: GitTransport) -> Self {
        Self {
            config,
            identity,
            name,
            machine_id,
            incarnation: new_incarnation(),
            git,
            protocol: AtomicI64::new(1),
            vault: Mutex::default(),
            active: Mutex::default(),
            checkouts: Mutex::default(),
            stopping: Default::default(),
            stop: CancellationToken::new(),
            sleep: SleepGuard::default(),
            workspace: Mutex::default(),
            usage: Default::default(),
            outbox: Mutex::default(),
        }
    }

    pub fn protocol(&self) -> i64 {
        self.protocol.load(Ordering::Relaxed)
    }

    /// Send on the current connection; dropped while disconnected, which the
    /// return value reports.
    /// Begin stopping. Returns false when the worker was already stopping, so
    /// only the first caller runs the shutdown.
    pub fn begin_stopping(&self) -> bool {
        let first = !self.stopping.swap(true, Ordering::SeqCst);
        self.stop.cancel();
        first
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Resolves once the worker begins stopping.
    pub async fn stopped(&self) {
        self.stop.cancelled().await
    }

    pub fn send(&self, message: Value) -> bool {
        match self.outbox.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            Some(outbox) => outbox.send(message.to_string()).is_ok(),
            None => false,
        }
    }

    pub fn connected(&self) -> bool {
        self.outbox.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|outbox| !outbox.is_closed())
    }

    pub fn set_outbox(&self, outbox: Option<mpsc::UnboundedSender<String>>) {
        *self.outbox.lock().unwrap_or_else(|p| p.into_inner()) = outbox;
    }

    pub fn log(&self, message: &str) {
        crate::logfile::line(message);
    }

    pub fn active_count(&self) -> usize {
        self.active.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    /// `test_shared` with an outbox the test reads.
    #[cfg(test)]
    pub fn for_test(data_dir: std::path::PathBuf) -> (Self, mpsc::UnboundedReceiver<String>) {
        let shared = test_shared(data_dir, "ws://127.0.0.1:1/api/worker");
        let (sender, outbox) = mpsc::unbounded_channel();
        shared.set_outbox(Some(sender));
        (shared, outbox)
    }
}

/// A `Shared` for tests: an in-memory identity, git transport into `data_dir`.
#[cfg(test)]
pub fn test_shared(data_dir: std::path::PathBuf, control_url: &str) -> Shared {
    let config = Config {
        control_url: control_url.into(),
        runtime_id: "rt_test".into(),
        token: "t".into(),
        name: None,
        max_concurrent: 0,
        data_dir: data_dir.clone(),
        force_git: true,
    };
    let identity = crate::identity::load_or_create_runtime_identity("rt_test", &autopilot_platform::secret_store::MemoryStore::new()).unwrap();
    let git = GitTransport { data_dir, control_base: crate::workspace::control_base_from_url(control_url) };
    Shared::new(config, identity, "Mac Studio".into(), None, git)
}
