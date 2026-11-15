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
    harness_instance_key, harness_instance_options, shared_usage_groups, usage_summary,
    HarnessInstanceOption, SharedUsageGroup,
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

/// `readyHarnesses`: detected, healthy and implemented, each adapter once.
pub fn ready_harnesses(harnesses: &[Harness]) -> Vec<&Harness> {
    let mut seen: Vec<&str> = Vec::new();
    harnesses
        .iter()
        .filter(|h| h.status == "ready")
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
    fn ready_harnesses_are_the_ready_adapters_once() {
        let harness = |adapter: Option<&str>, name: &str, status: &str| Harness {
            adapter: adapter.map(str::to_owned),
            name: name.into(),
            status: status.into(),
            ..Default::default()
        };
        let list = [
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
