//! What the server reads from its environment, read once at start.
//!
//! The variable names are the ones the TypeScript API has always used, so an
//! existing `.env`, compose file or cluster manifest keeps working unchanged.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::auth::AuthConfig;

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub port: u16,
    pub host: String,
    /// A real Postgres. Unset means the embedded PGlite in the data directory.
    pub database_url: Option<String>,
    pub auth: AuthConfig,
    /// The URL runs and tools reach this control plane on.
    pub public_url: String,
    pub repo_root: Option<PathBuf>,
    pub legacy: LegacyConfig,
    /// Answer through the TypeScript API even for routes this server owns,
    /// when a request carries `x-autopilot-legacy: 1`. Parity tests only.
    pub parity: bool,
    /// Who holds the workers' sockets (`AUTOPILOT_WORKER_HUB`).
    pub worker_hub: WorkerHubMode,
    /// Who serves `/api/stream` (`AUTOPILOT_STREAM`).
    pub stream: StreamMode,
    /// Who runs the plugins' server halves (`AUTOPILOT_PLUGIN_HOST`).
    pub plugin_host: PluginHostMode,
    /// `AUTOPILOT_LEGACY=off`: no TypeScript API at all. Every switch is
    /// `rust`, and a request this server would forward is answered 501.
    pub legacy_off: bool,
}

/// `typescript` (the default): the TypeScript API runs the plugins and
/// publishes what they provide, as before. `rust`: this server starts the
/// plugin processes, runs the `plugin.*` commands and publishes; the
/// TypeScript API keeps a copy of the registries for its own callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginHostMode {
    Rust,
    TypeScript,
}

impl PluginHostMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PluginHostMode::Rust => "rust",
            PluginHostMode::TypeScript => "typescript",
        }
    }
}

/// `typescript` (the default): `/api/stream` is forwarded to the TypeScript
/// API, as before. `rust`: this server serves it from Postgres notifications,
/// and the TypeScript API sends its own messages there; switching needs only
/// a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMode {
    Rust,
    TypeScript,
}

impl StreamMode {
    pub fn as_str(self) -> &'static str {
        match self {
            StreamMode::Rust => "rust",
            StreamMode::TypeScript => "typescript",
        }
    }
}

/// `typescript` (the default): the socket is forwarded to the TypeScript hub,
/// as before. `rust`: this server holds `/api/worker` and links to the
/// TypeScript hub for the runs; switching needs only a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerHubMode {
    Rust,
    TypeScript,
}

/// The TypeScript API, until every route has moved here.
#[derive(Debug, Clone)]
pub enum LegacyConfig {
    /// Start it as a child process on a loopback port and supervise it.
    Spawn { node: PathBuf, entry: PathBuf, port: Option<u16> },
    /// It is already running at this URL (tests, or a separately run API).
    External { url: String },
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|value| value.trim().to_string()).filter(|value| !value.is_empty())
}

/// The checkout this binary belongs to: `AUTOPILOT_REPO_ROOT`, else the first
/// directory above the working directory or the executable that holds the
/// pnpm workspace.
pub fn find_repo_root() -> Option<PathBuf> {
    if let Some(root) = var("AUTOPILOT_REPO_ROOT") {
        return Some(PathBuf::from(root));
    }
    let starts = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    starts.into_iter().flatten().find_map(|start| {
        start.ancestors().find(|dir| dir.join("pnpm-workspace.yaml").is_file()).map(Path::to_path_buf)
    })
}

impl Config {
    pub fn from_env(repo_root: Option<PathBuf>) -> Result<Config> {
        let cwd = std::env::current_dir().context("reading the working directory")?;
        let data_dir = cwd.join(var("DATA_DIR").unwrap_or_else(|| ".data".into()));
        let port = match var("PORT") {
            Some(value) => value.parse().with_context(|| format!("PORT={value} is not a port"))?,
            None => 3001,
        };
        let host = var("AUTOPILOT_HOST").unwrap_or_else(|| "127.0.0.1".into());
        let auth = AuthConfig::from_env()?;
        let public_url = var("AUTOPILOT_API_URL").unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let legacy = match var("AUTOPILOT_LEGACY_API_URL") {
            Some(url) => LegacyConfig::External { url: url.trim_end_matches('/').to_string() },
            None => {
                let root = repo_root.clone().context(
                    "the TypeScript API is not ported yet and its checkout was not found; set AUTOPILOT_REPO_ROOT",
                )?;
                LegacyConfig::Spawn {
                    node: var("AUTOPILOT_NODE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("node")),
                    entry: root.join("apps/api/src/server.ts"),
                    port: var("AUTOPILOT_LEGACY_API_PORT").map(|value| value.parse()).transpose()
                        .context("AUTOPILOT_LEGACY_API_PORT is not a port")?,
                }
            }
        };
        let worker_hub = match var("AUTOPILOT_WORKER_HUB").as_deref() {
            Some("rust") => WorkerHubMode::Rust,
            None | Some("typescript") => WorkerHubMode::TypeScript,
            Some(other) => anyhow::bail!("AUTOPILOT_WORKER_HUB={other} is neither rust nor typescript"),
        };
        let stream = match var("AUTOPILOT_STREAM").as_deref() {
            Some("rust") => StreamMode::Rust,
            None | Some("typescript") => StreamMode::TypeScript,
            Some(other) => anyhow::bail!("AUTOPILOT_STREAM={other} is neither rust nor typescript"),
        };
        let plugin_host = match var("AUTOPILOT_PLUGIN_HOST").as_deref() {
            Some("rust") => PluginHostMode::Rust,
            None | Some("typescript") => PluginHostMode::TypeScript,
            Some(other) => anyhow::bail!("AUTOPILOT_PLUGIN_HOST={other} is neither rust nor typescript"),
        };
        let legacy_off = match var("AUTOPILOT_LEGACY").as_deref() {
            Some("off") => true,
            None | Some("on") => false,
            Some(other) => anyhow::bail!("AUTOPILOT_LEGACY={other} is neither on nor off"),
        };
        if legacy_off && matches!(legacy, LegacyConfig::External { .. }) {
            anyhow::bail!("AUTOPILOT_LEGACY=off cannot be combined with AUTOPILOT_LEGACY_API_URL");
        }
        // With no TypeScript API, nothing but this server can hold the workers, the stream or the plugins.
        let (worker_hub, stream, plugin_host) =
            if legacy_off { (WorkerHubMode::Rust, StreamMode::Rust, PluginHostMode::Rust) } else { (worker_hub, stream, plugin_host) };
        // The link's secret and the stream and plugin switches reach only a TypeScript API this server starts.
        let external = matches!(legacy, LegacyConfig::External { .. });
        let plugin_host = if external { PluginHostMode::TypeScript } else { plugin_host };
        let worker_hub = if external { WorkerHubMode::TypeScript } else { worker_hub };
        let stream = if external { StreamMode::TypeScript } else { stream };
        Ok(Config {
            data_dir,
            port,
            host,
            database_url: var("DATABASE_URL"),
            auth,
            public_url,
            repo_root,
            legacy,
            parity: var("AUTOPILOT_PARITY").as_deref() == Some("1"),
            worker_hub,
            stream,
            plugin_host,
            legacy_off,
        })
    }
}
