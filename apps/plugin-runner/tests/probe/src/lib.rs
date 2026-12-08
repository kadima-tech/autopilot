//! Each tool tries one of the sandbox's walls; the runner's tests say what it may and may not do.

use autopilot_plugin_sdk::{export_plugin, http, json, log, storage, Plugin, Registrar, Tool, Value};

struct Probe;

fn tool(host: &mut Registrar, id: &str, handler: impl Fn(Value) -> autopilot_plugin_sdk::Result<Value> + 'static) {
    host.tool(Tool::new(id, id).permission("probe:run").roles(&["engineering"]).handler(move |input, _| handler(input)));
}

impl Plugin for Probe {
    fn setup(host: &mut Registrar) {
        tool(host, "count", |_| {
            let count = storage::get::<u64>("counts", "calls")?.unwrap_or(0) + 1;
            storage::put("counts", "calls", &count)?;
            log(format!("counted {count}"));
            Ok(json!({ "count": count, "listed": storage::list("counts")?.len() }))
        });
        tool(host, "fetch", |input| {
            let url = input.get("url").and_then(Value::as_str).unwrap_or_default();
            http::Request::get(url).send().map(|response| json!({ "status": response.status }))
        });
        tool(host, "environment", |_| {
            let files = std::fs::read_dir("/").map(|entries| entries.count()).map_err(|err| err.to_string());
            Ok(json!({ "env": std::env::vars().count(), "args": std::env::args().count(), "files": files.err() }))
        });
        tool(host, "spin", |_| {
            let mut n: u64 = 0;
            loop {
                n = std::hint::black_box(n.wrapping_add(1));
            }
        });
        tool(host, "hoard", |_| {
            let mut hoard: Vec<Vec<u8>> = Vec::new();
            loop {
                hoard.push(vec![1; 16 << 20]);
                std::hint::black_box(&hoard);
            }
        });
        tool(host, "panic", |_| panic!("the probe gave up"));
    }
}

export_plugin!(Probe);
