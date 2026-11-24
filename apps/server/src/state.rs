//! What every handler can reach.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use sqlx::PgPool;

use crate::config::Config;
use crate::legacy::Legacy;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub legacy: Arc<Legacy>,
    /// Projects whose memory index is being rebuilt, so one runs at a time.
    pub memory_rebuilds: Arc<Mutex<HashSet<String>>>,
}
