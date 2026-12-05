//! What every handler can reach.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use sqlx::PgPool;

use crate::config::Config;
use crate::domain::terminals::TerminalManager;
use crate::domain::step_runs::StepRuns;
use crate::domain::worker_hub::WorkerHub;
use crate::plugin_host::PluginHost;
use crate::stream::StreamHub;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    /// Projects whose memory index is being rebuilt, so one runs at a time.
    pub memory_rebuilds: Arc<Mutex<HashSet<String>>>,
    /// Holds the workers' sockets.
    pub hub: Arc<WorkerHub>,
    /// Hears every announcement for `/api/stream`.
    pub stream: Arc<StreamHub>,
    pub terminals: Arc<TerminalManager>,
    /// The playbook steps this server runs for a workstream's Verify panel.
    pub step_runs: Arc<StepRuns>,
    /// Runs the plugins.
    pub plugin_host: Arc<PluginHost>,
}

impl AppState {
    /// Send connected workers a fresh vault after a vault or account write committed.
    pub async fn push_vault(&self) {
        self.hub.push_vault().await;
    }
}
