//! The built-in plugins whose server half is compiled into this server
//! (`"server": { "runtime": "native" }`). The Node plugin host never loads
//! them: a reload takes what each registers from here, and the plugin host
//! calls each one's handlers directly.
//!
//! A native plugin with nothing to handle (a harness plugin, whose server
//! half is its `definition.json`) is not listed: its manifest is enough.

use anyhow::Result;
use futures_util::future::BoxFuture;
use serde_json::Value;

use autopilot_contracts::views::ProjectIntegrationAuth;

use crate::domain::hosted_commands::Reach;
use crate::plugin_host::process::CallError;
use crate::plugin_host::{storage, Forge, ToolCaller};

/// One workflow event a native plugin handles on one container.
pub struct NativeBinding {
    pub agent: String,
    pub event: &'static str,
}

/// A delivered workflow event, as a handler reads it.
pub struct WorkflowCall<'a> {
    pub agent: &'a str,
    pub event: &'a str,
    pub project_id: &'a str,
    pub payload: &'a Value,
    /// The delivery (`WorkflowDelivery`): the link, the nodes and their config.
    pub delivery: &'a Value,
}

/// One agent tool a native plugin provides; its library key is `<plugin id>.<id>`.
pub struct NativeTool {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub usage: &'static str,
    pub permission: &'static str,
    /// The tool's parameters (`ToolParameter[]`).
    pub parameters: Value,
    /// The agent roles it is granted to the first time it is seen.
    pub roles: &'static [&'static str],
    /// Whether it says per project whether it can be used (`tool_available`).
    pub checks_availability: bool,
}

/// A tool parameter (`ToolParameter`).
pub fn param(name: &str, kind: &str, description: &str, required: bool) -> Value {
    serde_json::json!({ "name": name, "type": kind, "description": description, "required": required })
}

/// `pluginToolKey`: a plugin tool's key in the tool library.
pub fn tool_key(plugin_id: &str, tool_id: &str) -> String {
    format!("{plugin_id}.{tool_id}")
}

pub trait NativePlugin: Sync {
    /// The manifest id.
    fn id(&self) -> &'static str;

    /// The workflow events it handles while it is in effect.
    fn workflow(&self) -> Vec<NativeBinding> {
        Vec::new()
    }

    /// Handle one delivered event it subscribed to; the answer is the handler's result.
    fn workflow_event<'a>(&'a self, reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>>;

    /// The node containers whose finished turns it handles (`turns.handle`).
    fn turns(&self) -> Vec<String> {
        Vec::new()
    }

    /// One finished turn of a container it handles (`NodeTurnResult`); the answer is the handler's.
    fn turn_result<'a>(&'a self, _reach: &'a Reach<'a>, _result: &'a Value) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Ok(Value::Null) })
    }

    /// The agent tools it provides.
    fn tools(&self) -> Vec<NativeTool> {
        Vec::new()
    }

    /// Whether `project_id` can use the tool, for one that checks.
    fn tool_available<'a>(&'a self, _reach: &'a Reach<'a>, _tool_id: &'a str, _project_id: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
    }

    /// Call one of its tools for an agent the caller describes.
    fn call_tool<'a>(&'a self, _reach: &'a Reach<'a>, tool_id: &'a str, _input: Value, _caller: &'a ToolCaller) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { anyhow::bail!("This plugin has no tool \"{tool_id}\".") })
    }

    /// What it adds to agents' instructions: (role, instructions).
    fn agents(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// The forges it provides while it is in effect.
    fn forges(&self) -> Vec<&'static dyn NativeForge> {
        Vec::new()
    }

    /// The trackers it provides while it is in effect.
    fn trackers(&self) -> Vec<&'static dyn NativeTracker> {
        Vec::new()
    }
}

/// What a native tracker's method answered, and whether it changed the board
/// (the `notify` callback a plugin host tracker is passed).
pub struct TrackerAnswer {
    pub result: Value,
    pub notified: bool,
}

impl TrackerAnswer {
    pub fn quiet(result: Value) -> TrackerAnswer {
        TrackerAnswer { result, notified: false }
    }
}

/// A tracker a native plugin provides (`TrackerDriver`).
pub trait NativeTracker: Sync {
    /// The provider id its connections are stored under (`project_integrations.provider`).
    fn provider(&self) -> &'static str;
    fn label(&self) -> &'static str;
    /// How its ticket is named in a refusal ("The Linear ticket").
    fn ticket_noun(&self) -> &'static str;
    /// Whether cards from no tracker follow it (`governsLocalCards`).
    fn governs_local_cards(&self) -> bool {
        false
    }

    /// A stored connection's view: its public config and whether it is
    /// configured (`parseConfig`, `publicConfig`, `configured`); why not,
    /// when the config does not parse.
    fn view(&self, raw: &Value) -> Result<(Value, bool), String>;

    /// The auth state a stored connection shows, from its config and its
    /// stored `status` (`auth`), as of `now_ms`; `None` for connected exactly
    /// when it is configured. A tracker whose credential can be revoked or
    /// expire reads the stored `needs_reauth` marker here.
    fn auth(&self, _raw: &Value, _status: &serde_json::Map<String, Value>, _now_ms: f64) -> Option<ProjectIntegrationAuth> {
        None
    }

    /// When `auth` may answer differently with nothing written (a token
    /// expiring), in epoch ms (`authChangesAt`).
    fn auth_changes_at(&self, _raw: &Value) -> Option<f64> {
        None
    }

    /// The config with any credential the tracker keeps outside the project
    /// row filled in (`withSharedCredential`), so the view reports the
    /// connection the project will actually use.
    fn with_shared_credential<'a>(&'a self, _db: &'a sqlx::PgPool, raw: serde_json::Map<String, Value>) -> BoxFuture<'a, serde_json::Map<String, Value>> {
        Box::pin(async move { raw })
    }

    /// `method` with the arguments the TypeScript driver takes, less the
    /// database the plugin host would put first (`parseConfig`, `autoStart`,
    /// `syncProject`, `syncAll`, `claim`, `ticket`, `ticketImages`, …). A
    /// method it does not have fails as `It has no <method>`.
    fn call<'a>(&'a self, reach: &'a Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<TrackerAnswer, CallError>>;
}

/// A forge a native plugin provides (`RepoProvider`).
pub trait NativeForge: Sync {
    /// What the server knows of it without calling it.
    fn descriptor(&self) -> Forge;

    /// `method` (a dotted path: `ci.runs`) with the arguments the TypeScript
    /// method takes. A method it does not have fails as `It has no <method>`,
    /// as a plugin host forge's does.
    fn call<'a>(&'a self, reach: &'a Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<Value, CallError>>;
}

/// The failure of a method a forge does not have (`It has no <method>`).
pub fn no_such_method(method: &str) -> CallError {
    CallError::new(format!("It has no {method}"))
}

/// A line in the server log on behalf of a plugin.
pub fn plugin_log(plugin_id: &str, message: &str) {
    println!("[plugin {plugin_id}] {message}");
}

/// The project's workflow node for a plugin's container, or none when the project has not added it.
pub async fn project_node(db: &sqlx::PgPool, project_id: &str, agent: &str) -> Result<Option<autopilot_contracts::project_workflow::ProjectWorkflowNode>> {
    let configuration: Option<Option<Value>> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let view = autopilot_contracts::project_workflow::project_workflow(&configuration.flatten().map(|stored| crate::db::stored_json(&stored)).unwrap_or(Value::Null));
    Ok(view.workflow.nodes.into_iter().find(|node| autopilot_contracts::workflow_events::node_agent_ref(node) == Some(agent)))
}

/// A native plugin's own storage (`PluginStorage`), the same rows a Node plugin's `host.storage` writes.
pub struct NativeStorage<'a> {
    pub db: &'a sqlx::PgPool,
    pub plugin_id: &'a str,
}

impl NativeStorage<'_> {
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        storage::serve(self.db, self.plugin_id, method, &params).await.map_err(anyhow::Error::msg)
    }

    /// The stored value, or null.
    pub async fn get(&self, collection: &str, key: &str) -> Result<Value> {
        self.call("storage.get", serde_json::json!({ "collection": collection, "key": key })).await
    }

    pub async fn put(&self, collection: &str, key: &str, value: Value) -> Result<()> {
        self.call("storage.put", serde_json::json!({ "collection": collection, "key": key, "value": value })).await.map(drop)
    }

    pub async fn delete(&self, collection: &str, key: &str) -> Result<()> {
        self.call("storage.delete", serde_json::json!({ "collection": collection, "key": key })).await.map(drop)
    }

    /// Every `(key, value)` of a collection, by key.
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

/// The native plugin with this manifest id, when it handles anything.
pub fn native_plugin(id: &str) -> Option<&'static dyn NativePlugin> {
    NATIVE.iter().copied().find(|plugin| plugin.id() == id)
}

/// The native tracker with this provider id, whichever plugin provides it.
pub fn native_tracker(provider: &str) -> Option<&'static dyn NativeTracker> {
    NATIVE.iter().flat_map(|plugin| plugin.trackers()).find(|tracker| tracker.provider() == provider)
}

/// Every native tracker's provider id, in or out of effect.
pub fn native_tracker_providers() -> Vec<&'static str> {
    NATIVE.iter().flat_map(|plugin| plugin.trackers()).map(|tracker| tracker.provider()).collect()
}

/// The native forge with this id, whichever plugin provides it.
pub fn native_forge(id: &str) -> Option<&'static dyn NativeForge> {
    NATIVE.iter().flat_map(|plugin| plugin.forges()).find(|forge| forge.descriptor().id == id)
}

/// Whether the plugin with this manifest id is installed and enabled (`pluginEnabled`).
pub async fn plugin_enabled(db: &sqlx::PgPool, id: &str) -> Result<bool> {
    Ok(crate::domain::workspace::list_plugins(db).await?.iter().any(|plugin| plugin.manifest.id == id && plugin.enabled))
}
