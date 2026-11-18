//! The worker's configuration, read once from its environment.

use std::path::PathBuf;

use autopilot_worker_kit::env::{raw_var, var};
use autopilot_worker_kit::paths::home_dir;

pub struct Config {
    pub control_url: String,
    pub runtime_id: String,
    pub token: String,
    /// `RUNTIME_NAME`, else resolved to the computer's own name at start.
    pub name: Option<String>,
    /// 0 means the control plane's default.
    pub max_concurrent: i64,
    /// Clones and scratch directories for leases on a control plane whose disk this runtime cannot see.
    pub data_dir: PathBuf,
    /// Never use the control plane's data directory, even when it is visible.
    pub force_git: bool,
}

pub const HEARTBEAT_MS: u64 = 5000;
pub const HARNESS_RESCAN_MS: u64 = 45_000;

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let control_url = raw_var("CONTROL_URL").unwrap_or_else(|| "ws://127.0.0.1:3001/api/worker".into());
        let runtime_id = raw_var("RUNTIME_ID").unwrap_or_else(|| "rt_local".into());
        let token = match raw_var("RUNTIME_TOKEN_FILE") {
            Some(file) => std::fs::read_to_string(&file).map_err(|err| anyhow::anyhow!("could not read RUNTIME_TOKEN_FILE {file}: {err}"))?.trim().to_owned(),
            None => raw_var("RUNTIME_TOKEN").unwrap_or_else(|| "dev-local-token".into()),
        };
        let max_concurrent = raw_var("AUTOPILOT_MAX_CONCURRENT_RUNS").and_then(|v| v.trim().parse::<f64>().ok()).map(|v| v.floor() as i64).unwrap_or(0);
        let data_dir = var("AUTOPILOT_WORKER_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| var("DATA_DIR").map(|dir| PathBuf::from(dir).join("runtimes").join(&runtime_id)))
            .unwrap_or_else(|| home_dir().join(".autopilot").join("runtimes").join(&runtime_id));
        let data_dir = if data_dir.is_absolute() { data_dir } else { std::env::current_dir()?.join(data_dir) };
        Ok(Self {
            control_url,
            runtime_id,
            token,
            name: var("RUNTIME_NAME"),
            max_concurrent: max_concurrent.max(0),
            data_dir,
            force_git: var("AUTOPILOT_WORKER_TRANSPORT").as_deref() == Some("git"),
        })
    }
}
