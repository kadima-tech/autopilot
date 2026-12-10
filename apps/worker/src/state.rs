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

/// For this connection only.
#[derive(Default)]
pub struct VaultKey {
    pub key: Option<String>,
    /// For an actionable lease error.
    pub error: Option<String>,
}

/// A random per-process id. Long enough to avoid collisions, short enough to log.
fn new_incarnation() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        // A failed RNG must not make the worker unusable; pid and clock still distinguish this process.
        return format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// After an outage the same run can be granted again while its old turn still runs.
pub struct ActiveRun {
    pub cancel: CancellationToken,
    pub run_id: String,
    pub workstream_id: String,
}

/// For `credential.file.write`.
#[derive(Clone)]
pub struct RunCheckout {
    pub run_id: String,
    pub worktree: std::path::PathBuf,
    pub redact: Arc<dyn Fn(&str) + Send + Sync>,
}

pub struct Shared {
    pub config: Config,
    pub identity: RuntimeIdentity,
    pub name: String,
    pub machine_id: Option<String>,
    /// A restarted worker must not adopt old leases.
    pub incarnation: String,
    pub git: GitTransport,
    /// A run that outlives a reconnect follows the new control plane's protocol.
    pub protocol: AtomicI64,
    pub vault: Mutex<VaultKey>,
    pub active: Mutex<HashMap<String, ActiveRun>>,
    pub checkouts: Mutex<HashMap<String, RunCheckout>>,
    /// Runs push what they have and leave the control plane to resume them instead of reporting cancelled.
    stopping: std::sync::atomic::AtomicBool,
    /// The connection closes on it, so leasing stops the moment the worker begins to stop.
    stop: CancellationToken,
    pub sleep: SleepGuard,
    pub workspace: Mutex<Option<crate::workspace_vault::OpenWorkspace>>,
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

    /// Returns false when the worker was already stopping, so only the first caller runs the shutdown.
    pub fn begin_stopping(&self) -> bool {
        let first = !self.stopping.swap(true, Ordering::SeqCst);
        self.stop.cancel();
        first
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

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

    #[cfg(test)]
    pub fn for_test(data_dir: std::path::PathBuf) -> (Self, mpsc::UnboundedReceiver<String>) {
        let shared = test_shared(data_dir, "ws://127.0.0.1:1/api/worker");
        let (sender, outbox) = mpsc::unbounded_channel();
        shared.set_outbox(Some(sender));
        (shared, outbox)
    }
}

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
