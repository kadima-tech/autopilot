//! Write an installed Autopilot plugin in Rust: a `cdylib` built for `wasm32-wasip2` (`crates/plugin-sdk/wit/plugin.wit`).
//!
//! ```ignore
//! use autopilot_plugin_sdk::{export_plugin, json, Plugin, Registrar, Tool};
//!
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     fn setup(host: &mut Registrar) {
//!         host.tool(Tool::new("hello", "Say hello").usage("No input.").permission("hello:read").roles(&["engineering"]).handler(|_, _| Ok(json!("hello"))));
//!     }
//! }
//!
//! export_plugin!(Hello);
//! ```
//!
//! `setup` runs for every call, in a fresh instance: it must only register; what a plugin keeps goes in its [`storage`].

mod registrar;

pub mod http;
pub mod storage;

pub use registrar::{Parameter, Plugin, PluginInfo, Registrar, Ticket, Tool, ToolContext, TrackerContext, WorkflowEvent};
pub use serde_json::{self, json, Value};

/// The interface version a manifest names as `server.api` for a plugin built with this crate.
pub const API_VERSION: u32 = 2;

pub type Result<T, E = String> = std::result::Result<T, E>;

#[doc(hidden)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "plugin",
        pub_export_macro: true,
        export_macro_name: "__export_plugin_world",
        default_bindings_module: "autopilot_plugin_sdk::bindings",
    });
}

use bindings::autopilot::plugin::host;

pub fn log(message: impl AsRef<str>) {
    host::log(message.as_ref());
}

/// `request` is a `NodeTurnRequest` whose `agent` is `<plugin id>/<contribution>`; answers the turn's id.
pub fn enqueue_turn(request: &Value) -> Result<String> {
    let answer: Value = serde_json::from_str(&host::enqueue_turn(&request.to_string())?).map_err(|err| err.to_string())?;
    Ok(answer.get("id").and_then(Value::as_str).unwrap_or_default().to_string())
}

#[doc(hidden)]
pub fn run_setup<P: Plugin>(plugin: &str) -> Result<String> {
    Ok(registrar::registered::<P>(plugin)?.describe().to_string())
}

#[doc(hidden)]
pub fn run_call<P: Plugin>(plugin: &str, method: &str, params: &str) -> Result<String> {
    let params: Value = serde_json::from_str(params).map_err(|err| err.to_string())?;
    Ok(registrar::registered::<P>(plugin)?.call(method, &params)?.to_string())
}

#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty) => {
        struct __AutopilotPluginExport;

        impl $crate::bindings::exports::autopilot::plugin::guest::Guest for __AutopilotPluginExport {
            fn setup(plugin: ::std::string::String) -> ::std::result::Result<::std::string::String, ::std::string::String> {
                $crate::run_setup::<$plugin>(&plugin)
            }

            fn call(
                plugin: ::std::string::String,
                method: ::std::string::String,
                params: ::std::string::String,
            ) -> ::std::result::Result<::std::string::String, ::std::string::String> {
                $crate::run_call::<$plugin>(&plugin, &method, &params)
            }
        }

        $crate::bindings::__export_plugin_world!(__AutopilotPluginExport with_types_in $crate::bindings);
    };
}
