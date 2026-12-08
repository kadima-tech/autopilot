//! What the server reads from its environment, read once at start.
//!
//! The variable names are the ones the TypeScript API used, so an existing
//! `.env`, compose file or cluster manifest keeps working unchanged.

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
    /// The checkout: the built-in plugin host and the plugin processes run
    /// from its TypeScript (`plugin_host`).
    pub repo_root: PathBuf,
    /// The Node binary that runs them (`AUTOPILOT_NODE`, default `node`).
    pub node: PathBuf,
    /// The binary that runs an installed WebAssembly plugin
    /// (`AUTOPILOT_PLUGIN_RUNNER`, default `autopilot-plugin-runner` beside this server).
    pub plugin_runner: PathBuf,
}

/// `autopilot-plugin-runner` beside this server's binary, as a build or an image puts it.
pub fn default_plugin_runner() -> PathBuf {
    let name = format!("autopilot-plugin-runner{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join(&name))).unwrap_or_else(|| PathBuf::from(name))
}

impl Config {
    /// This server on this machine, for its own child processes: the bound
    /// address, or loopback when it listens on every interface.
    pub fn local_url(&self) -> String {
        let host = match self.host.as_str() {
            "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
            host => host,
        };
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
        format!("http://{host}:{}", self.port)
    }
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
        for retired in ["AUTOPILOT_WORKER_HUB", "AUTOPILOT_STREAM", "AUTOPILOT_PLUGIN_HOST", "AUTOPILOT_LEGACY", "AUTOPILOT_LEGACY_API_URL", "AUTOPILOT_LEGACY_API_PORT"] {
            if var(retired).is_some() {
                eprintln!("[server] {retired} is ignored: the TypeScript API is gone and this server holds everything it did");
            }
        }
        let repo_root = repo_root.context("the plugin host runs from the checkout, which was not found; set AUTOPILOT_REPO_ROOT")?;
        Ok(Config {
            data_dir,
            port,
            host,
            database_url: var("DATABASE_URL"),
            auth,
            public_url,
            repo_root,
            node: var("AUTOPILOT_NODE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("node")),
            plugin_runner: var("AUTOPILOT_PLUGIN_RUNNER").map(PathBuf::from).unwrap_or_else(default_plugin_runner),
        })
    }
}
