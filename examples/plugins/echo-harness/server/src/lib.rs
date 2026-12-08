//! The control plane's half. It runs as WebAssembly in Autopilot's sandbox
//! and only describes the harness; nothing here runs on a worker.

use autopilot_plugin_sdk::{export_plugin, Plugin, Registrar, Value};

struct EchoHarness;

impl Plugin for EchoHarness {
    fn setup(host: &mut Registrar) {
        let definition: Value = autopilot_plugin_sdk::serde_json::from_str(include_str!("../../harness.json")).expect("harness.json is JSON");
        host.harness(definition);
    }
}

export_plugin!(EchoHarness);
