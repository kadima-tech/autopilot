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

#[derive(Default)]
pub struct VaultKey {
    pub key: Option<String>,
    pub error: Option<String>,
}

fn new_incarnation() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        return format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub struct ActiveRun {
    pub cancel: CancellationToken,
    pub run_id: String,
    pub workstream_id: String,
}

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
    pub incarnation: String,
    pub git: GitTransport,
    pub protocol: AtomicI64,
    pub vault: Mutex<VaultKey>,
    pub active: Mutex<HashMap<String, ActiveRun>>,
    pub completions: crate::completions::Completions,
    pub checkouts: Mutex<HashMap<String, RunCheckout>>,
    /// The runs that can be asked to move to another computer now, by lease id.
    pub movable: Mutex<HashMap<String, Arc<crate::handoff::Leaving>>>,
    stopping: std::sync::atomic::AtomicBool,
    stop: CancellationToken,
    pub sleep: SleepGuard,
    pub workspace: Mutex<Option<crate::workspace_vault::OpenWorkspace>>,
    pub usage: crate::profile_usage::ProfileUsage,
    pub phones: Arc<crate::phones::Phones>,
    pub links: crate::reach::Links,
    /// The devices this computer makes.
    pub devices: crate::devices::Devices,
    /// Set in a device that a host made.
    pub host: Option<Arc<crate::devices::link::HostLink>>,
    outbox: Mutex<Option<mpsc::UnboundedSender<String>>>,
}

impl Shared {
    pub fn new(config: Config, identity: RuntimeIdentity, name: String, machine_id: Option<String>, git: GitTransport) -> Self {
        let phones = Arc::new(crate::phones::Phones::new(config.data_dir.join("phones")));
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
            completions: Default::default(),
            checkouts: Mutex::default(),
            movable: Mutex::default(),
            stopping: Default::default(),
            stop: CancellationToken::new(),
            sleep: SleepGuard::default(),
            workspace: Mutex::default(),
            usage: Default::default(),
            phones,
            links: Default::default(),
            devices: Default::default(),
            host: None,
            outbox: Mutex::default(),
        }
    }

    pub fn protocol(&self) -> i64 {
        self.protocol.load(Ordering::Relaxed)
    }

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

    /// Keeps this computer from sleeping while it, or a device it made, has a run.
    pub fn stay_awake(&self) {
        let runs = self.active_count();
        if let Some(host) = &self.host {
            return host.tell_runs(runs);
        }
        self.sleep.update(runs + self.devices.runs());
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
        ticket: None,
    };
    let identity = crate::identity::load_or_create_runtime_identity("rt_test", &autopilot_platform::secret_store::MemoryStore::new()).unwrap();
    let git = GitTransport { data_dir, control_base: crate::workspace::control_base_from_url(control_url) };
    Shared::new(config, identity, "Mac Studio".into(), None, git)
}
