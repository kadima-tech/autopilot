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
    pub hub: Arc<WorkerHub>,
    pub stream: Arc<StreamHub>,
    pub terminals: Arc<TerminalManager>,
    pub step_runs: Arc<StepRuns>,
    pub plugin_host: Arc<PluginHost>,
}

impl AppState {
    /// Send connected workers a fresh vault after a vault or account write committed.
    pub async fn push_vault(&self) {
        self.hub.push_vault().await;
    }
}
