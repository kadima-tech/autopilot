//! Write an installed Autopilot plugin in Rust.
//!
//! A plugin is a `cdylib` built for `wasm32-wasip2`: a WebAssembly component
//! the server runs in its sandbox (`crates/plugin-sdk/wit/plugin.wit`). It
//! implements [`Plugin`], registers what it provides in `setup`, and exports
//! itself with [`export_plugin!`]:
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
//! `setup` runs for every call, in a fresh instance: it must only register.
//! What a plugin keeps between calls goes in its [`storage`].
//!
//! Staying compatible: what crosses into the server is JSON, so this crate
//! and the server's side only grow. A plugin states the interface version it
//! was built for in its manifest (`server.api`, [`API_VERSION`]).

mod registrar;

pub mod http;
pub mod storage;

pub use registrar::{Parameter, Plugin, PluginInfo, Registrar, Ticket, Tool, ToolContext, TrackerContext, WorkflowEvent};
pub use serde_json::{self, json, Value};

/// The interface version a manifest names as `server.api` for a plugin built with this crate.
pub const API_VERSION: u32 = 2;

/// What a handler answers: a value, or why it could not.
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

/// One line in the plugin's log.
pub fn log(message: impl AsRef<str>) {
    host::log(message.as_ref());
}

/// Queue an agent turn for one of this plugin's node containers
/// (`NodeTurnRequest`: `agent` is `<plugin id>/<contribution>`). Answers the turn's id.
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

/// Export `$plugin` (a type implementing [`Plugin`]) as the component's plugin.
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
