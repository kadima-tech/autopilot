//! `GET /api/agent/tools`: the run-scoped tools a harness can call, with the
//! input each takes (`agent_tool_catalog.json`, as `routes.ts` listed them).

use autopilot_contracts::discovery::ReproductionHow;
use serde_json::{json, Value};

const CATALOG: &str = include_str!("agent_tool_catalog.json");

pub fn tool_catalog() -> Value {
    let mut catalog: Value = serde_json::from_str(CATALOG).expect("the agent tool catalog is JSON");
    let discovery = catalog["tools"].as_array_mut().and_then(|tools| tools.iter_mut().find(|tool| tool["name"] == "record_discovery"));
    if let Some(how) = discovery.and_then(|tool| tool.pointer_mut("/input/properties/reproduction/properties/how")) {
        how["enum"] = json!(ReproductionHow::WIRE);
    }
    catalog
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reproduction_names_how_it_was_observed() {
        let catalog = super::tool_catalog();
        let discovery = catalog["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "record_discovery").unwrap();
        let how = &discovery["input"]["properties"]["reproduction"]["properties"]["how"]["enum"];
        assert_eq!(how, &serde_json::json!(autopilot_contracts::discovery::ReproductionHow::WIRE));
    }
}
