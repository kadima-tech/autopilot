//! What every handler can reach.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use sqlx::PgPool;

use crate::config::Config;
use crate::domain::terminals::TerminalManager;
use crate::domain::step_runs::StepRuns;
use crate::domain::worker_hub::WorkerHub;
use crate::legacy::Legacy;
use crate::plugin_host::PluginHost;
use crate::stream::StreamHub;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub legacy: Arc<Legacy>,
    /// Projects whose memory index is being rebuilt, so one runs at a time.
    pub memory_rebuilds: Arc<Mutex<HashSet<String>>>,
    /// Holds the workers' sockets with `AUTOPILOT_WORKER_HUB=rust`; `None` forwards them to the TypeScript hub.
    pub hub: Option<Arc<WorkerHub>>,
    /// Hears every announcement with `AUTOPILOT_STREAM=rust`; `None` forwards `/api/stream` to the TypeScript API.
    pub stream: Option<Arc<StreamHub>>,
    pub terminals: Arc<TerminalManager>,
    /// The playbook steps this server runs for a workstream's Verify panel.
    pub step_runs: Arc<StepRuns>,
    /// Runs the plugins with `AUTOPILOT_PLUGIN_HOST=rust`; `None` leaves them, their commands and their routes to the TypeScript API.
    pub plugin_host: Option<Arc<PluginHost>>,
}

impl AppState {
    /// Send connected workers a fresh vault after a vault or account write committed.
    pub async fn push_vault(&self) {
        if let Some(hub) = &self.hub {
            hub.push_vault().await;
        }
    }
}
