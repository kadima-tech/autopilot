//! What every handler can reach.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use sqlx::PgPool;

use crate::config::Config;
use crate::domain::worker_hub::WorkerHub;
use crate::legacy::Legacy;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub legacy: Arc<Legacy>,
    /// Projects whose memory index is being rebuilt, so one runs at a time.
    pub memory_rebuilds: Arc<Mutex<HashSet<String>>>,
    /// Holds the workers' sockets with `AUTOPILOT_WORKER_HUB=rust`; `None` forwards them to the TypeScript hub.
    pub hub: Option<Arc<WorkerHub>>,
}

impl AppState {
    /// Send connected workers a fresh vault after a vault or account write committed.
    pub async fn push_vault(&self) {
        if let Some(hub) = &self.hub {
            hub.push_vault().await;
        }
    }
}
