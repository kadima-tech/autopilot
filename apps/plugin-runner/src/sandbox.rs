//! One plugin component and what it may reach.
//!
//! Every call gets a fresh instance of the component, linked once at setup:
//! calls run side by side, a trap or a leak ends with its call, and nothing
//! a plugin keeps outside its storage survives. Each instance has
//! - no files, no environment and no arguments, and its standard output
//!   discarded (its standard error is the plugin's log);
//! - no sockets: `wasi:sockets` is linked but every address is refused;
//! - outbound HTTP (`wasi:http`) only to the hosts its manifest lists;
//! - at most [`MEMORY_MAX`] of memory, and a deadline after which it traps.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::error::Context;
use wasmtime::{Config, Engine, Result, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpHooks, WasiHttpView};

use crate::channel::Link;

wasmtime::component::bindgen!({
    path: "../../crates/plugin-sdk/wit",
    world: "plugin",
    imports: { default: async },
    exports: { default: async },
});

use autopilot::plugin::host;

/// The most memory one call's instance may grow to.
pub const MEMORY_MAX: usize = 256 << 20;
/// How often the deadline clock ticks.
pub const TICK: Duration = Duration::from_millis(50);

/// The engine every plugin compiles on, with its deadline clock running.
pub fn engine() -> Result<Engine> {
    let mut config = Config::new();
    config.wasm_component_model(true).epoch_interruption(true);
    let engine = Engine::new(&config)?;
    let ticking = engine.weak();
    std::thread::spawn(move || {
        while let Some(engine) = ticking.upgrade() {
            engine.increment_epoch();
            drop(engine);
            std::thread::sleep(TICK);
        }
    });
    Ok(engine)
}

/// The hosts a plugin may send HTTP requests to, and nothing else.
pub struct Network {
    hosts: Arc<Vec<String>>,
}

impl Network {
    pub fn allows(hosts: &[String], authority: &str) -> bool {
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let host = host.strip_prefix('[').and_then(|rest| rest.split_once(']')).map_or_else(|| host.split(':').next().unwrap_or(host), |(ip, _)| ip);
        hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(host))
    }
}

impl WasiHttpHooks for Network {
    fn send_request(
        &mut self,
        request: http::Request<wasmtime_wasi_http::WasiBody>,
        options: Option<wasmtime_wasi_http::RequestOptions>,
        fut: Box<dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>> + Send>,
    ) -> Box<
        dyn std::future::Future<
                Output = Result<(http::Response<wasmtime_wasi_http::WasiBody>, Box<dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>> + Send>), wasmtime_wasi_http::Error>,
            > + Send,
    > {
        _ = fut;
        let authority = request.uri().authority().map(|authority| authority.as_str().to_string()).unwrap_or_default();
        let allowed = Network::allows(&self.hosts, &authority);
        Box::new(async move {
            if !allowed {
                return Err(wasmtime_wasi_http::Error::HttpRequestDenied);
            }
            use http_body_util::BodyExt;
            let (response, io) = wasmtime_wasi_http::default_send_request(request, options).await?;
            Ok((response.map(BodyExt::boxed_unsync), Box::new(io) as Box<dyn std::future::Future<Output = _> + Send>))
        })
    }
}

/// What one call's instance holds.
pub struct State {
    wasi: WasiCtx,
    http: WasiHttpCtx,
    network: Network,
    table: ResourceTable,
    limits: StoreLimits,
    link: Link,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl WasiHttpView for State {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView { ctx: &mut self.http, table: &mut self.table, hooks: &mut self.network }
    }
}

fn parse(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|err| format!("The plugin sent something that is not JSON: {err}"))
}

impl host::Host for State {
    async fn log(&mut self, message: String) {
        self.link.log(&message);
    }

    async fn storage_get(&mut self, collection: String, key: String) -> Result<Option<String>, String> {
        let value = self.link.request("storage.get", json!({ "collection": collection, "key": key })).await?;
        Ok((!value.is_null()).then(|| value.to_string()))
    }

    async fn storage_put(&mut self, collection: String, key: String, value: String) -> Result<(), String> {
        self.link.request("storage.put", json!({ "collection": collection, "key": key, "value": parse(&value)? })).await.map(drop)
    }

    async fn storage_delete(&mut self, collection: String, key: String) -> Result<(), String> {
        self.link.request("storage.delete", json!({ "collection": collection, "key": key })).await.map(drop)
    }

    async fn storage_list(&mut self, collection: String) -> Result<String, String> {
        Ok(self.link.request("storage.list", json!({ "collection": collection })).await?.to_string())
    }

    async fn enqueue_turn(&mut self, request: String) -> Result<String, String> {
        Ok(self.link.request("turns.enqueue", parse(&request)?).await?.to_string())
    }
}

/// A plugin set up: its component linked, ready for an instance per call.
pub struct Loaded {
    engine: Engine,
    pre: PluginPre<State>,
    hosts: Arc<Vec<String>>,
    /// `{ id, version }`, as each call tells the plugin.
    plugin: String,
}

impl Loaded {
    pub fn load(engine: &Engine, entry: &Path, plugin: &Value, hosts: Vec<String>) -> Result<Loaded> {
        let component = Component::from_file(engine, entry).with_context(|| format!("The plugin's module ({}) is not a WebAssembly component", entry.display()))?;
        let mut linker = Linker::<State>::new(engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)?;
        Plugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
        let pre = PluginPre::new(linker.instantiate_pre(&component).context("The plugin needs something this Autopilot does not offer")?)?;
        Ok(Loaded { engine: engine.clone(), pre, hosts: Arc::new(hosts), plugin: plugin.to_string() })
    }

    fn store(&self, link: &Link, deadline: Duration) -> Store<State> {
        let state = State {
            // No preopened folders, environment or arguments; standard error is the plugin's log.
            wasi: WasiCtx::builder().inherit_stderr().build(),
            http: WasiHttpCtx::new(),
            network: Network { hosts: self.hosts.clone() },
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new().memory_size(MEMORY_MAX).trap_on_grow_failure(true).build(),
            link: link.clone(),
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        store.set_epoch_deadline(deadline.as_millis().div_ceil(TICK.as_millis()).max(1) as u64);
        store.epoch_deadline_trap();
        store
    }

    /// The plugin's registrations.
    pub async fn setup(&self, link: &Link, deadline: Duration) -> Result<Value, String> {
        let mut store = self.store(link, deadline);
        let instance = self.pre.instantiate_async(&mut store).await.map_err(|err| failed(&err))?;
        let answer = instance.autopilot_plugin_guest().call_setup(&mut store, &self.plugin).await.map_err(|err| failed(&err))?;
        parse(&answer?)
    }

    /// One call: a tool, a tracker's tickets, a workflow event or a turn's result.
    pub async fn call(&self, link: &Link, method: &str, params: &Value, deadline: Duration) -> Result<Value, String> {
        let mut store = self.store(link, deadline);
        let instance = self.pre.instantiate_async(&mut store).await.map_err(|err| failed(&err))?;
        let answer = instance.autopilot_plugin_guest().call_call(&mut store, &self.plugin, method, &params.to_string()).await.map_err(|err| failed(&err))?;
        parse(&answer?)
    }
}

/// What a trap or a refused instance is reported as.
fn failed(err: &wasmtime::Error) -> String {
    match err.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::Interrupt) => "The plugin did not answer in time and was stopped".into(),
        Some(trap) => format!("The plugin failed: {trap}"),
        None => format!("The plugin failed: {err:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::Network;

    #[test]
    fn only_listed_hosts_are_reachable() {
        let hosts = vec!["api.linear.app".to_string()];
        assert!(Network::allows(&hosts, "api.linear.app"));
        assert!(Network::allows(&hosts, "API.Linear.app:443"));
        assert!(!Network::allows(&hosts, "linear.app"));
        assert!(!Network::allows(&hosts, "api.linear.app.evil.test"));
        assert!(!Network::allows(&hosts, "api.linear.app@evil.test"));
        assert!(!Network::allows(&[], "api.linear.app"));
        assert!(!Network::allows(&["::1".to_string()], "[::2]:80"));
        assert!(Network::allows(&["::1".to_string()], "[::1]:80"));
    }
}
