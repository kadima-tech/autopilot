//! Built-in plugins whose server half is compiled in (`"server": { "runtime": "native" }`); one with nothing to handle is not listed.

use anyhow::Result;
use futures_util::future::BoxFuture;
use serde_json::Value;

use autopilot_contracts::views::ProjectIntegrationAuth;

use crate::domain::hosted_commands::Reach;
use crate::plugin_host::process::CallError;
use crate::plugin_host::{storage, Forge, ToolCaller};

pub struct NativeBinding {
    pub agent: String,
    pub event: &'static str,
}

pub struct WorkflowCall<'a> {
    pub agent: &'a str,
    pub event: &'a str,
    pub project_id: &'a str,
    pub payload: &'a Value,
    /// The link, the nodes and their config.
    pub delivery: &'a Value,
}

/// Its library key is `<plugin id>.<id>`.
pub struct NativeTool {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub usage: &'static str,
    pub permission: &'static str,
    pub parameters: Value,
    /// The agent roles it is granted to the first time it is seen.
    pub roles: &'static [&'static str],
    /// Whether it answers `tool_available` per project.
    pub checks_availability: bool,
}

pub fn param(name: &str, kind: &str, description: &str, required: bool) -> Value {
    serde_json::json!({ "name": name, "type": kind, "description": description, "required": required })
}

pub fn tool_key(plugin_id: &str, tool_id: &str) -> String {
    format!("{plugin_id}.{tool_id}")
}

pub trait NativePlugin: Sync {
    fn id(&self) -> &'static str;

    fn workflow(&self) -> Vec<NativeBinding> {
        Vec::new()
    }

    fn workflow_event<'a>(&'a self, reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>>;

    fn turns(&self) -> Vec<String> {
        Vec::new()
    }

    fn turn_result<'a>(&'a self, _reach: &'a Reach<'a>, _result: &'a Value) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Ok(Value::Null) })
    }

    fn tools(&self) -> Vec<NativeTool> {
        Vec::new()
    }

    fn tool_available<'a>(&'a self, _reach: &'a Reach<'a>, _tool_id: &'a str, _project_id: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
    }

    fn call_tool<'a>(&'a self, _reach: &'a Reach<'a>, tool_id: &'a str, _input: Value, _caller: &'a ToolCaller) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { anyhow::bail!("This plugin has no tool \"{tool_id}\".") })
    }

    /// `(role, instructions)`.
    fn agents(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn forges(&self) -> Vec<&'static dyn NativeForge> {
        Vec::new()
    }

    fn trackers(&self) -> Vec<&'static dyn NativeTracker> {
        Vec::new()
    }
}

/// `notified`: the method changed the board.
pub struct TrackerAnswer {
    pub result: Value,
    pub notified: bool,
}

impl TrackerAnswer {
    pub fn quiet(result: Value) -> TrackerAnswer {
        TrackerAnswer { result, notified: false }
    }
}

pub trait NativeTracker: Sync {
    /// The `project_integrations.provider` its connections are stored under.
    fn provider(&self) -> &'static str;
    fn label(&self) -> &'static str;
    /// How its ticket is named in a refusal ("The Linear ticket").
    fn ticket_noun(&self) -> &'static str;
    /// Whether cards from no tracker follow it.
    fn governs_local_cards(&self) -> bool {
        false
    }

    /// The public config and whether it is configured; `Err` when the config does not parse.
    fn view(&self, raw: &Value) -> Result<(Value, bool), String>;

    /// `None` means connected exactly when configured; a revocable credential reads the stored `needs_reauth` marker here.
    fn auth(&self, _raw: &Value, _status: &serde_json::Map<String, Value>, _now_ms: f64) -> Option<ProjectIntegrationAuth> {
        None
    }

    /// When `auth` may answer differently with nothing written (a token expiring), in epoch ms.
    fn auth_changes_at(&self, _raw: &Value) -> Option<f64> {
        None
    }

    /// Fills in any credential kept outside the project row, so the view reports the connection the project will actually use.
    fn with_shared_credential<'a>(&'a self, _db: &'a sqlx::PgPool, raw: serde_json::Map<String, Value>) -> BoxFuture<'a, serde_json::Map<String, Value>> {
        Box::pin(async move { raw })
    }

    /// A method it does not have fails as `It has no <method>`.
    fn call<'a>(&'a self, reach: &'a Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<TrackerAnswer, CallError>>;
}

pub trait NativeForge: Sync {
    fn descriptor(&self) -> Forge;

    /// `method` is a dotted path (`ci.runs`); one it does not have fails as `It has no <method>`.
    fn call<'a>(&'a self, reach: &'a Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<Value, CallError>>;
}

pub fn no_such_method(method: &str) -> CallError {
    CallError::new(format!("It has no {method}"))
}

pub fn plugin_log(plugin_id: &str, message: &str) {
    println!("[plugin {plugin_id}] {message}");
}

pub async fn project_node(db: &sqlx::PgPool, project_id: &str, agent: &str) -> Result<Option<autopilot_contracts::project_workflow::ProjectWorkflowNode>> {
    let configuration: Option<Option<Value>> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let view = autopilot_contracts::project_workflow::project_workflow(&configuration.flatten().map(|stored| crate::db::stored_json(&stored)).unwrap_or(Value::Null));
    Ok(view.workflow.nodes.into_iter().find(|node| autopilot_contracts::workflow_events::node_agent_ref(node) == Some(agent)))
}

/// The same rows an installed plugin's `host.storage` writes.
pub struct NativeStorage<'a> {
    pub db: &'a sqlx::PgPool,
    pub plugin_id: &'a str,
}

impl NativeStorage<'_> {
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        storage::serve(self.db, self.plugin_id, method, &params).await.map_err(anyhow::Error::msg)
    }

    pub async fn get(&self, collection: &str, key: &str) -> Result<Value> {
        self.call("storage.get", serde_json::json!({ "collection": collection, "key": key })).await
    }

    pub async fn put(&self, collection: &str, key: &str, value: Value) -> Result<()> {
        self.call("storage.put", serde_json::json!({ "collection": collection, "key": key, "value": value })).await.map(drop)
    }

    pub async fn delete(&self, collection: &str, key: &str) -> Result<()> {
        self.call("storage.delete", serde_json::json!({ "collection": collection, "key": key })).await.map(drop)
    }

    /// Ordered by key.
    pub async fn list(&self, collection: &str) -> Result<Vec<(String, Value)>> {
        let rows = self.call("storage.list", serde_json::json!({ "collection": collection })).await?;
        Ok(rows
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| (row["key"].as_str().unwrap_or_default().to_string(), row["value"].clone()))
            .collect())
    }
}

static NATIVE: &[&dyn NativePlugin] = &[&super::ci_responder::CiResponderPlugin, &super::discovery::DiscoveryPlugin, &super::tech_debt::TechDebtPlugin, &super::formal_verification::FormalVerificationPlugin, &super::review::ReviewPlugin, &super::canvas::CanvasPlugin, &super::gitlab::GitLabPlugin, &super::linear::LinearPlugin, &super::github::GitHubPlugin];

pub fn native_plugin(id: &str) -> Option<&'static dyn NativePlugin> {
    NATIVE.iter().copied().find(|plugin| plugin.id() == id)
}

pub fn native_tracker(provider: &str) -> Option<&'static dyn NativeTracker> {
    NATIVE.iter().flat_map(|plugin| plugin.trackers()).find(|tracker| tracker.provider() == provider)
}

/// In or out of effect.
pub fn native_tracker_providers() -> Vec<&'static str> {
    NATIVE.iter().flat_map(|plugin| plugin.trackers()).map(|tracker| tracker.provider()).collect()
}

pub fn native_forge(id: &str) -> Option<&'static dyn NativeForge> {
    NATIVE.iter().flat_map(|plugin| plugin.forges()).find(|forge| forge.descriptor().id == id)
}

pub async fn plugin_enabled(db: &sqlx::PgPool, id: &str) -> Result<bool> {
    Ok(crate::domain::workspace::list_plugins(db).await?.iter().any(|plugin| plugin.manifest.id == id && plugin.enabled))
}
