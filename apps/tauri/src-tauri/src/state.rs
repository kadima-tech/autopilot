use crate::attention::AttentionRecord;
use crate::backend::Backend;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Work that arrived before the React app called `ready()`.
#[derive(Debug, Default)]
pub struct Pending {
    pub renderer_ready: bool,
    pub workstream: Option<String>,
    pub command: Option<String>,
}

pub struct AppState {
    pub pending: Mutex<Pending>,
    pub attention: Mutex<Vec<AttentionRecord>>,
    pub backend: Mutex<Option<Backend>>,
    pub poller: Mutex<Option<JoinHandle<()>>>,
    pub poller_stop: Arc<AtomicBool>,
    pub quitting: AtomicBool,
    /// Notification id -> workstream to reveal when the notification is clicked.
    pub notification_targets: Mutex<HashMap<i32, String>>,
    notification_sequence: AtomicI32,
    /// Origins the main webview may navigate to. Anything else opens outside.
    pub allowed_origins: Arc<Mutex<HashSet<String>>>,
    pub surfaces: crate::surfaces::SurfaceState,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            pending: Mutex::new(Pending::default()),
            attention: Mutex::new(Vec::new()),
            backend: Mutex::new(None),
            poller: Mutex::new(None),
            poller_stop: Arc::new(AtomicBool::new(false)),
            quitting: AtomicBool::new(false),
            notification_targets: Mutex::new(HashMap::new()),
            notification_sequence: AtomicI32::new(0),
            allowed_origins: Arc::new(Mutex::new(HashSet::new())),
            surfaces: Default::default(),
        }
    }
}

impl AppState {
    pub fn allow_origin(&self, origin: impl Into<String>) {
        lock(&self.allowed_origins).insert(origin.into());
    }

    pub fn is_allowed_origin(&self, origin: &str) -> bool {
        lock(&self.allowed_origins).contains(origin)
    }

    pub fn next_notification_id(&self) -> i32 {
        self.notification_sequence.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn active_attention(&self) -> usize {
        lock(&self.attention).len()
    }

    pub fn stopping(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
