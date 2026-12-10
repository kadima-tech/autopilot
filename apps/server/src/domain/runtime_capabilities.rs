use std::collections::HashSet;

use autopilot_contracts::harnesses::harness_definitions;
use serde_json::{Map, Value};

const SCRIPTED: &str = "scripted";

/// Which harnesses are offered is decided at the control plane; the stored report stays whole for a plugin turned back on.
pub fn offered_capabilities(reported: &Value) -> Map<String, Value> {
    let parsed = crate::db::stored_json(reported);
    let Value::Object(caps) = parsed else { return Map::new() };
    let definitions = harness_definitions();
    let harness_ids: HashSet<&str> = definitions.iter().map(|definition| definition.id()).collect();
    let mut adapters: HashSet<&str> = HashSet::from([SCRIPTED]);
    adapters.extend(definitions.iter().filter_map(|definition| definition.spec.adapter.as_deref()));

    let named = |field: &str, ids: &HashSet<&str>, entry: &Value| {
        entry.get(field).and_then(Value::as_str).is_some_and(|id| ids.contains(id))
    };
    let mut out = caps.clone();
    for key in ["adapters", "harnesses", "instances", "configCandidates"] {
        let Some(Value::Array(list)) = caps.get(key) else { continue };
        let kept = list
            .iter()
            .filter(|entry| match key {
                "adapters" => entry.as_str().is_some_and(|name| adapters.contains(name)),
                "harnesses" => named("id", &harness_ids, entry),
                _ => named("harnessId", &harness_ids, entry),
            })
            .cloned()
            .collect();
        out.insert(key.to_string(), Value::Array(kept));
    }
    out
}
