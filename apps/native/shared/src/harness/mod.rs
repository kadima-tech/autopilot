//! Harness and model choice, in one place for every native surface.
//!
//! - [`policy`]: a project's harness policy (`projectHarnessPolicy`,
//!   `projectAllowsHarness`, `projectHarnessAccount`, `projectHarnessModel`).
//! - [`instances`]: a ready harness × account, with one labelling
//!   (`harnessInstanceOptions` from `packages/contracts`) and usage.
//! - [`catalog`]: the live model catalog (`catalogForAdapter`, `modelSupport`
//!   and the picker's options and status lines from `apps/web/src/lib/models.ts`
//!   and `ModelPicker.tsx`).
//! - [`selection`]: one [`HarnessSelection`] (instance + model) with its
//!   defaults, validation and request fields, and the [`PickerView`] the
//!   GPUI picker renders.

pub mod catalog;
pub mod definition;
pub mod instances;
pub mod policy;
pub mod selection;

pub use catalog::{
    catalog_for_adapter, model_support, CatalogState, ModelOption, ModelSupport, NoteTone,
};
pub use instances::{
    found_candidates, harness_instance_key, harness_instance_options, shared_usage_groups,
    usage_summary, FoundCandidate, HarnessInstanceOption, SharedUsageGroup,
};
pub use policy::HarnessPolicy;
pub use selection::{
    HarnessSelection, InstanceChoice, ModelPart, ModelWire, PickerContext, PickerSpec, PickerView,
    RequestFields,
};

use crate::api::Harness;

/// `HARNESS_DEFAULT_MODEL`: the explicit "use the harness's configured model".
pub const HARNESS_DEFAULT_MODEL: &str = "default";
/// The deterministic test double; always allowed and never takes a model.
pub const SCRIPTED: &str = "scripted";

pub fn is_harness_default_model(value: &str) -> bool {
    let raw = value.trim();
    if raw.is_empty() {
        return false;
    }
    let tail = raw.rsplit('/').next().unwrap_or(raw);
    tail == HARNESS_DEFAULT_MODEL || tail == "harness-default"
}

/// `normalizeHarnessModel`. An empty value is "not chosen", which differs
/// from the harness default.
pub fn normalize_model(value: &str, adapter: &str) -> Option<String> {
    let raw = value.trim();
    if raw.is_empty() {
        return None;
    }
    if is_harness_default_model(raw) {
        return Some(HARNESS_DEFAULT_MODEL.to_owned());
    }
    if !adapter.is_empty() {
        if let Some(rest) = raw.strip_prefix(&format!("{adapter}/")) {
            return (!rest.is_empty()).then(|| rest.to_owned());
        }
    }
    Some(raw.to_owned())
}

/// `qualifiedHarnessModel`: the default sentinel names its harness.
pub fn qualified_model(adapter: &str, value: &str) -> String {
    match normalize_model(value, adapter) {
        None => String::new(),
        Some(model) if model == HARNESS_DEFAULT_MODEL => {
            format!("{adapter}/{HARNESS_DEFAULT_MODEL}")
        }
        Some(model) => model,
    }
}

/// What to say when the control plane does not report which accounts are
/// configured: it is older than this app, so the app cannot tell an account
/// from a config a computer merely has and offers none.
pub const CONTROL_PLANE_OUTDATED: &str = "This control plane is older than the app and does not say which accounts are set up, so none can be offered. Update the control plane, then reopen this.";

/// Whether the control plane predates configured accounts: it lists
/// profiles but states the account kind of none of them.
pub fn accounts_unreported(harnesses: &[Harness]) -> bool {
    let mut profiles = harnesses.iter().flat_map(|h| h.profiles.iter()).peekable();
    profiles.peek().is_some() && profiles.all(|profile| profile.account.is_none())
}

/// The harnesses a project can run on: detected, healthy, implemented and
/// with at least one configured account, each adapter once. A harness that
/// is installed but has no account is not offered anywhere.
pub fn ready_harnesses(harnesses: &[Harness]) -> Vec<&Harness> {
    let mut seen: Vec<&str> = Vec::new();
    harnesses
        .iter()
        .filter(|h| h.status == "ready" && h.profiles.iter().any(|p| p.is_configured()))
        .filter(|h| {
            let adapter = h.adapter.as_deref().unwrap_or("").trim();
            if adapter.is_empty() || seen.contains(&adapter) {
                return false;
            }
            seen.push(adapter);
            true
        })
        .collect()
}

/// The detected harness behind an adapter (or harness id).
pub fn harness_for<'a>(harnesses: &'a [Harness], adapter: &str) -> Option<&'a Harness> {
    let adapter = adapter.trim();
    if adapter.is_empty() {
        return None;
    }
    harnesses
        .iter()
        .find(|h| h.adapter.as_deref() == Some(adapter))
        .or_else(|| harnesses.iter().find(|h| h.id == adapter))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_normalise_like_the_contract() {
        assert_eq!(normalize_model("", "claude"), None);
        assert_eq!(
            normalize_model("claude/opus", "claude").as_deref(),
            Some("opus")
        );
        assert_eq!(
            normalize_model("claude/default", "claude").as_deref(),
            Some("default")
        );
        assert_eq!(
            normalize_model("harness-default", "x").as_deref(),
            Some("default")
        );
        assert_eq!(normalize_model("claude/", "claude"), None);
        assert_eq!(
            normalize_model(" sonnet ", "claude").as_deref(),
            Some("sonnet")
        );
        assert_eq!(qualified_model("codex", "default"), "codex/default");
        assert_eq!(qualified_model("codex", "codex/gpt-5"), "gpt-5");
        assert_eq!(qualified_model("codex", ""), "");
    }

    #[test]
    fn an_older_control_plane_is_told_apart_from_having_no_accounts() {
        let with = |profiles: Vec<crate::api::HarnessProfile>| Harness { profiles, ..Default::default() };
        let stated = instances::tests::account("a", "a");
        let unstated = crate::api::HarnessProfile { account: None, ..stated.clone() };
        assert!(!accounts_unreported(&[with(Vec::new())]), "no profiles at all is simply no accounts");
        assert!(accounts_unreported(&[with(vec![unstated.clone()])]));
        assert!(!accounts_unreported(&[with(vec![unstated, stated])]));
    }

    #[test]
    fn ready_harnesses_are_the_ready_adapters_once() {
        let harness = |adapter: Option<&str>, name: &str, status: &str| Harness {
            adapter: adapter.map(str::to_owned),
            name: name.into(),
            status: status.into(),
            profiles: vec![instances::tests::account("acct", "main")],
            ..Default::default()
        };
        let list = [
            // Installed and healthy, but with no account there is nothing to run it on.
            Harness {
                profiles: Vec::new(),
                ..harness(Some("grok"), "Grok", "ready")
            },
            harness(Some("codex"), "Codex", "ready"),
            harness(Some("claude"), "", "ready"),
            harness(Some("codex"), "Codex 2", "ready"),
            harness(Some("opencode"), "OpenCode", "missing"),
            harness(None, "Mystery", "ready"),
        ];
        let adapters: Vec<&str> = ready_harnesses(&list)
            .iter()
            .map(|h| h.adapter.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(adapters, ["codex", "claude"]);
        assert_eq!(
            harness_for(&list, "codex").map(|h| h.name.as_str()),
            Some("Codex")
        );
    }
}
