//! `projectHarnessPolicy` and its readers from `packages/contracts`.

use super::{normalize_model, SCRIPTED};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The policy stored in `project.configuration`. `allowed` is `None` until
/// the project narrows the fleet; an explicit list, even empty, is enforced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessPolicy {
    pub allowed: Option<Vec<String>>,
    pub default_harness: Option<String>,
    pub accounts: BTreeMap<String, String>,
    pub models: BTreeMap<String, String>,
    /// Routing is on unless the project explicitly turned it off.
    pub auto_route_models: bool,
    /// Every tool call is allowed without asking. Off unless explicitly on;
    /// port of `projectAutoApprovesTools` in `packages/contracts`.
    pub auto_approve_tools: bool,
    /// How a run on this project pays: `Some("subscription")`,
    /// `Some("credits")` or `None` when the project has not chosen. The run
    /// records the resolved choice before it spends.
    pub billing_mode: Option<String>,
}

/// `AUTO_APPROVE_TOOLS_KEY` in `packages/contracts/src/tool-approval.ts`.
pub const AUTO_APPROVE_TOOLS_KEY: &str = "autoApproveTools";

impl Default for HarnessPolicy {
    fn default() -> Self {
        Self {
            allowed: None,
            default_harness: None,
            accounts: BTreeMap::new(),
            models: BTreeMap::new(),
            auto_route_models: true,
            auto_approve_tools: false,
            billing_mode: None,
        }
    }
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    let raw: Vec<&str> = match value? {
        Value::String(text) => text.split(',').collect(),
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    let mut out: Vec<String> = Vec::new();
    for entry in raw.into_iter().map(str::trim).filter(|e| !e.is_empty()) {
        if !out.iter().any(|seen| seen == entry) {
            out.push(entry.to_owned());
        }
    }
    Some(out)
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    let Some(Value::Object(map)) = value else {
        return BTreeMap::new();
    };
    map.iter()
        .filter_map(|(key, value)| {
            let key = key.trim();
            let value = value.as_str()?.trim();
            (!key.is_empty() && !value.is_empty()).then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

impl HarnessPolicy {
    /// Older and alternate keys are read too, so a save migrates them.
    pub fn read(configuration: &Map<String, Value>) -> Self {
        let pick = |keys: &[&str]| keys.iter().find_map(|key| configuration.get(*key));
        let default_harness = pick(&["defaultHarness", "defaultAdapter"])
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let auto_route_models = pick(&["autoRouteModels", "autoRoute"])
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Self {
            allowed: string_list(pick(&["allowedHarnesses", "harnesses", "allowedAdapters"])),
            default_harness,
            accounts: string_map(pick(&["harnessAccounts", "accounts"])),
            models: string_map(pick(&["harnessModels", "models"])),
            auto_route_models,
            auto_approve_tools: configuration.get(AUTO_APPROVE_TOOLS_KEY)
                == Some(&Value::Bool(true)),
            billing_mode: pick(&["billingMode", "billing"])
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| *value == "subscription" || *value == "credits")
                .map(str::to_owned),
        }
    }

    /// `projectAllowsHarness`: the scripted adapter is always allowed.
    pub fn allows_harness(&self, adapter: &str) -> bool {
        adapter == SCRIPTED
            || self
                .allowed
                .as_ref()
                .is_none_or(|allowed| allowed.iter().any(|a| a == adapter))
    }

    /// `projectHarnessAccount`: the profile id this project pins for an adapter.
    pub fn account(&self, adapter: &str) -> Option<&str> {
        self.accounts.get(adapter).map(String::as_str)
    }

    /// `projectHarnessModel`: the saved model, normalised; `None` when unset.
    pub fn model(&self, adapter: &str) -> Option<String> {
        normalize_model(self.models.get(adapter)?, adapter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn the_policy_reads_canonical_and_legacy_keys() {
        let policy = HarnessPolicy::read(&config(json!({
            "allowedAdapters": "claude, codex,claude, ",
            "defaultAdapter": " codex ",
            "accounts": { "claude": " work ", "bad": 3, " ": "x" },
            "harnessModels": { "claude": "claude/opus" },
        })));
        assert_eq!(policy.allowed, Some(vec!["claude".into(), "codex".into()]));
        assert_eq!(policy.default_harness.as_deref(), Some("codex"));
        assert_eq!(policy.account("claude"), Some("work"));
        assert_eq!(policy.accounts.len(), 1);
        assert_eq!(policy.model("claude").as_deref(), Some("opus"));
        assert_eq!(policy.model("codex"), None);
        assert_eq!(HarnessPolicy::read(&Map::new()).allowed, None);
        let empty = HarnessPolicy::read(&config(json!({ "allowedHarnesses": [] })));
        assert_eq!(empty.allowed, Some(vec![]));
        assert!(!empty.allows_harness("claude"));
        assert!(empty.allows_harness(SCRIPTED));
        assert!(HarnessPolicy::default().allows_harness("claude"));
    }
}
