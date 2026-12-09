//! `autopilot-plugin-runner`: runs one installed plugin, compiled to a
//! WebAssembly component (`crates/plugin-sdk/wit/plugin.wit`), for the
//! server's plugin host. The server starts it with the plugin channel on
//! `NODE_CHANNEL_FD`, an empty environment and no arguments, and restarts it
//! if it exits; see `apps/server/src/plugin_host/process.rs`.
//!
//! The server asks `setup` (`{ entry, plugin: { id, version }, network }`)
//! and then calls (`tool`, `tracker.list`, `workflow.event`, `turns.result`)
//! with the plugin's own parameters. The runner never reads anything but
//! the entry module the server names.

mod channel;
mod sandbox;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::sync::RwLock;

use channel::Link;
use sandbox::Loaded;

/// Under the server's own deadlines (15 s and 60 s), so a slow plugin is
/// answered with why rather than killed with every call in flight.
const SETUP_DEADLINE: Duration = Duration::from_secs(14);
const CALL_DEADLINE: Duration = Duration::from_secs(55);

/// A shorter call deadline, for tests: the server starts the runner with an empty environment.
fn call_deadline() -> Duration {
    std::env::var("AUTOPILOT_PLUGIN_CALL_DEADLINE_MS").ok().and_then(|ms| ms.parse().ok()).map_or(CALL_DEADLINE, Duration::from_millis)
}

/// The calls a plugin answers through `guest.call`.
const CALLS: [&str; 4] = ["tool", "tracker.list", "workflow.event", "turns.result"];

#[tokio::main]
async fn main() -> Result<()> {
    let fd: i32 = std::env::var("NODE_CHANNEL_FD").context("NODE_CHANNEL_FD is not set: the runner is started by the server")?.parse()?;
    let engine = sandbox::engine().map_err(|err| anyhow::anyhow!("{err:#}"))?;
    let (link, mut lines) = Link::open(fd)?;
    let loaded: Arc<RwLock<Option<Arc<Loaded>>>> = Arc::default();
    while let Some(line) = lines.next_line().await? {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        match message.get("kind").and_then(Value::as_str) {
            Some("response") => link.answered(&message),
            Some("request") => {
                let (link, loaded, engine) = (link.clone(), loaded.clone(), engine.clone());
                tokio::spawn(async move {
                    let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
                    let params = message.get("params").cloned().unwrap_or(Value::Null);
                    let answer = handle(&engine, &link, &loaded, method, &params).await;
                    link.respond(&message["id"], answer);
                });
            }
            _ => {}
        }
    }
    Ok(())
}

async fn handle(engine: &wasmtime::Engine, link: &Link, loaded: &RwLock<Option<Arc<Loaded>>>, method: &str, params: &Value) -> Result<Value, String> {
    if method == "setup" {
        let entry = PathBuf::from(params.get("entry").and_then(Value::as_str).unwrap_or_default());
        let hosts = params.get("network").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let plugin = Loaded::load(engine, &entry, params.get("plugin").unwrap_or(&Value::Null), hosts).map_err(|err| format!("{err:#}"))?;
        let plugin = Arc::new(plugin);
        let setup = plugin.setup(link, SETUP_DEADLINE).await?;
        *loaded.write().await = Some(plugin);
        return Ok(setup);
    }
    if !CALLS.contains(&method) {
        return Err(format!("Unknown request: {method}"));
    }
    let plugin = loaded.read().await.clone().ok_or("The plugin is not set up")?;
    plugin.call(link, method, params, call_deadline()).await
}
