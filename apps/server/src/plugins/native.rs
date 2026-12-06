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

use crate::domain::hosted_commands::Reach;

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
}

static NATIVE: &[&dyn NativePlugin] = &[&super::ci_responder::CiResponderPlugin, &super::discovery::DiscoveryPlugin];

/// The native plugin with this manifest id, when it handles anything.
pub fn native_plugin(id: &str) -> Option<&'static dyn NativePlugin> {
    NATIVE.iter().copied().find(|plugin| plugin.id() == id)
}

/// Whether the plugin with this manifest id is installed and enabled (`pluginEnabled`).
pub async fn plugin_enabled(db: &sqlx::PgPool, id: &str) -> Result<bool> {
    Ok(crate::domain::workspace::list_plugins(db).await?.iter().any(|plugin| plugin.manifest.id == id && plugin.enabled))
}
