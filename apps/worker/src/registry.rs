//! Which built-in harnesses are offered is the control plane's decision.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use autopilot_contracts::harnesses::{harness_definitions_problem, set_harness_definitions, HarnessDefinition};
use autopilot_worker_kit::harness::{definitions_from_json, worker_harness_problem};
use autopilot_worker_kit::{WorkerHarness, WorkerPlugin};

/// Detected and listed but not drivable yet.
const DETECTION_ONLY: &str = include_str!("../../../plugins/harness-detect/definition.json");

fn plugins() -> Vec<WorkerPlugin> {
    vec![
        autopilot_worker_harness_claude::plugin(),
        autopilot_worker_harness_codex::plugin(),
        autopilot_worker_harness_opencode::plugin(),
        autopilot_worker_harness_grok::plugin(),
        autopilot_worker_harness_antigravity::plugin(),
        autopilot_worker_harness_dsh::plugin(),
        WorkerPlugin { id: "autopilot.harness-detect", definitions: definitions_from_json(DETECTION_ONLY), harnesses: Vec::new() },
    ]
}

fn modules() -> &'static OnceLock<HashMap<String, Arc<dyn WorkerHarness>>> {
    static MODULES: OnceLock<HashMap<String, Arc<dyn WorkerHarness>>> = OnceLock::new();
    &MODULES
}

/// A clash between definitions and modules is a build mistake.
pub fn load() -> anyhow::Result<()> {
    let plugins = plugins();
    let definitions: Vec<HarnessDefinition> = plugins.iter().flat_map(|plugin| plugin.definitions.clone()).collect();
    let harnesses: Vec<Arc<dyn WorkerHarness>> = plugins.iter().flat_map(|plugin| plugin.harnesses.clone()).collect();
    if let Some(problem) = harness_definitions_problem(&definitions).or_else(|| worker_harness_problem(&definitions, &harnesses)) {
        anyhow::bail!(problem);
    }
    set_harness_definitions(definitions);
    let _ = modules().set(harnesses.into_iter().map(|harness| (harness.id().to_owned(), harness)).collect());
    Ok(())
}

/// A harness id is also its adapter name.
pub fn harness(id: &str) -> Option<Arc<dyn WorkerHarness>> {
    modules().get()?.get(id).cloned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_built_in_plugins_agree_with_each_other() {
        super::load().unwrap();
        assert!(super::harness("claude").is_some());
        assert!(super::harness("gemini").is_none());
        assert!(autopilot_contracts::harnesses::harness_definition("gemini").is_some());
    }
}
