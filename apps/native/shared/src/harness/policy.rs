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
    /// Run on another allowed harness when the chosen one is unavailable;
    /// on unless the project turned it off.
    pub harness_fallback: bool,
    /// Every tool call is allowed without asking. Off unless explicitly on;
    /// port of `projectAutoApprovesTools` in `packages/contracts`.
    pub auto_approve_tools: bool,
    /// How a run on this project pays: `Some("subscription")`,
    /// `Some("credits")` or `None` when the project has not chosen. The run
    /// records the resolved choice before it spends.
    pub billing_mode: Option<String>,
}

/// `AUTO_APPROVE_TOOLS_KEY` from the contracts.
pub use autopilot_contracts::tool_approval::AUTO_APPROVE_TOOLS_KEY;

/// The tool-approval choice a composer offers, off then on.
pub const TOOL_APPROVAL_LABELS: [&str; 2] = ["Ask before tools", "Auto-approve tools"];
pub const TOOL_APPROVAL_HINT: &str =
    "Whether agents in this project run tool calls without asking you first";

impl Default for HarnessPolicy {
    fn default() -> Self {
        Self::read(&Map::new())
    }
}

impl HarnessPolicy {
    /// The contracts' `projectHarnessPolicy`, `projectAutoApprovesTools` and
    /// `projectBillingMode`, read once. Older and alternate keys are read too,
    /// so a save migrates them.
    pub fn read(configuration: &Map<String, Value>) -> Self {
        let configuration = Value::Object(configuration.clone());
        let policy = autopilot_contracts::views::project_harness_policy(&configuration);
        Self {
            allowed: policy.allowed_harnesses,
            default_harness: policy.default_harness,
            accounts: policy.harness_accounts.into_iter().collect(),
            models: policy.harness_models.into_iter().collect(),
            auto_route_models: policy.auto_route_models,
            harness_fallback: policy.harness_fallback,
            auto_approve_tools: autopilot_contracts::tool_approval::project_auto_approves_tools(
                &configuration,
            ),
            billing_mode: autopilot_contracts::credential_broker::project_billing_mode(
                &configuration,
            )
            .map(|mode| mode.as_str().to_owned()),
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
