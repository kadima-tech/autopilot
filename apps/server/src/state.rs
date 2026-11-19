//! What every handler can reach.

use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;
use crate::legacy::Legacy;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub legacy: Arc<Legacy>,
}
