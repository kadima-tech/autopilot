//! Harness settings: configured once globally, overridden per project
//!.
//!
//! Every surface reads the effective configuration from
//! [`effective_project_configuration`]: a project value wins, then the global
//! default, then each reader's built-in default.

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::credential_broker::{normalize_billing_mode, BillingMode};
use crate::view;

#[crate::contract(rename_all = "camelCase")]
pub enum HarnessSettingKey {
    AllowedHarnesses,
    DefaultHarness,
    HarnessAccounts,
    HarnessModels,
    AutoRouteModels,
    BillingMode,
    AutoApproveTools,
    HarnessFallback,
}

pub const HARNESS_SETTING_KEYS: &[&str] = HarnessSettingKey::WIRE;

impl HarnessSettingKey {
    /// Older names a stored configuration may use for the same setting.
    pub fn aliases(self) -> &'static [&'static str] {
        match self {
            HarnessSettingKey::AllowedHarnesses => &["allowedHarnesses", "harnesses", "allowedAdapters"],
            HarnessSettingKey::DefaultHarness => &["defaultHarness", "defaultAdapter"],
            HarnessSettingKey::HarnessAccounts => &["harnessAccounts", "accounts"],
            HarnessSettingKey::HarnessModels => &["harnessModels", "models"],
            HarnessSettingKey::AutoRouteModels => &["autoRouteModels", "autoRoute"],
            HarnessSettingKey::BillingMode => &["billingMode", "billing"],
            HarnessSettingKey::AutoApproveTools => &["autoApproveTools"],
            HarnessSettingKey::HarnessFallback => &["harnessFallback"],
        }
    }

    fn is_map(self) -> bool {
        matches!(self, HarnessSettingKey::HarnessAccounts | HarnessSettingKey::HarnessModels)
    }
}

/// The harness settings a configuration sets.
#[view]
#[derive(Default)]
pub struct HarnessSettings {
    #[contract(optional)]
    pub allowed_harnesses: Option<Vec<String>>,
    #[contract(optional)]
    pub default_harness: Option<String>,
    #[contract(optional)]
    pub harness_accounts: Option<IndexMap<String, String>>,
    #[contract(optional)]
    pub harness_models: Option<IndexMap<String, String>>,
    #[contract(optional)]
    pub auto_route_models: Option<bool>,
    #[contract(optional)]
    pub billing_mode: Option<BillingMode>,
    #[contract(optional)]
    pub auto_approve_tools: Option<bool>,
    /// Run on another allowed harness when the chosen one is unavailable; on unless turned off.
    #[contract(optional)]
    pub harness_fallback: Option<bool>,
}

/// Where an effective value came from.
#[crate::contract]
pub enum HarnessSettingSource {
    Project,
    Global,
    Default,
}

#[view]
pub struct EffectiveHarnessSettings {
    /// The project's configuration with every harness setting resolved.
    pub configuration: Map<String, Value>,
    pub sources: IndexMap<HarnessSettingKey, HarnessSettingSource>,
}

/// An object, or a JSON string holding one; anything else is empty.
fn record(value: &Value) -> Map<String, Value> {
    match value {
        Value::String(text) => serde_json::from_str::<Value>(text).map(|parsed| record(&parsed)).unwrap_or_default(),
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

/// A list, or a comma-separated string. An empty list is a real choice (none).
pub(crate) fn string_list(value: &Value) -> Option<Vec<String>> {
    let raw: Vec<Value> = match value {
        Value::String(text) => text.split(',').map(|part| Value::String(part.to_string())).collect(),
        Value::Array(items) => items.clone(),
        _ => return None,
    };
    let mut out: Vec<String> = Vec::new();
    for entry in raw {
        let Some(text) = entry.as_str() else { continue };
        let text = crate::js::trim(text);
        if !text.is_empty() && !out.iter().any(|seen| seen == text) {
            out.push(text.to_string());
        }
    }
    Some(out)
}

/// Per-adapter values; an empty map sets nothing.
fn string_map(value: &Value) -> Option<IndexMap<String, String>> {
    let mut out = IndexMap::new();
    for (key, entry) in record(value) {
        let key = crate::js::trim(&key).to_string();
        let entry = entry.as_str().map(crate::js::trim).unwrap_or_default().to_string();
        if !key.is_empty() && !entry.is_empty() {
            out.insert(key, entry);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn parse_value(key: HarnessSettingKey, value: &Value) -> Option<Value> {
    match key {
        HarnessSettingKey::AllowedHarnesses => string_list(value).map(|list| serde_json::json!(list)),
        HarnessSettingKey::DefaultHarness => value
            .as_str()
            .map(crate::js::trim)
            .filter(|text| !text.is_empty())
            .map(|text| Value::String(text.to_string())),
        HarnessSettingKey::HarnessAccounts | HarnessSettingKey::HarnessModels => {
            string_map(value).map(|map| serde_json::to_value(map).unwrap())
        }
        HarnessSettingKey::AutoRouteModels | HarnessSettingKey::AutoApproveTools | HarnessSettingKey::HarnessFallback => value.as_bool().map(Value::Bool),
        HarnessSettingKey::BillingMode => normalize_billing_mode(value).map(|mode| Value::String(mode.as_str().to_string())),
    }
}

fn pick_values(configuration: &Value) -> Map<String, Value> {
    let config = record(configuration);
    let mut out = Map::new();
    for key in HarnessSettingKey::ALL {
        for alias in key.aliases() {
            let Some(raw) = config.get(*alias) else { continue };
            if let Some(value) = parse_value(*key, raw) {
                out.insert(key.as_str().to_string(), value);
                break;
            }
        }
    }
    out
}

/// The harness settings a configuration sets, under their current names.
pub fn pick_harness_settings(configuration: &Value) -> HarnessSettings {
    serde_json::from_value(Value::Object(pick_values(configuration))).expect("picked settings are well-formed")
}

/// A configuration with its harness settings (and their old names) removed.
pub fn without_harness_settings(configuration: &Value) -> Map<String, Value> {
    let mut out = record(configuration);
    for key in HarnessSettingKey::ALL {
        for alias in key.aliases() {
            out.shift_remove(*alias);
        }
    }
    out
}

/// Resolve a project's harness settings against the global defaults. Account
/// and model maps merge per harness; a project's harness list replaces the
/// global one.
pub fn effective_project_configuration(global_defaults: Option<&HarnessSettings>, project_configuration: &Value) -> EffectiveHarnessSettings {
    let own = pick_values(project_configuration);
    let global = match global_defaults {
        Some(settings) => pick_values(&serde_json::to_value(settings).unwrap()),
        None => Map::new(),
    };
    let mut configuration = without_harness_settings(project_configuration);
    let mut sources = IndexMap::new();
    for key in HarnessSettingKey::ALL {
        let name = key.as_str();
        match (own.get(name), global.get(name)) {
            (Some(mine), theirs) => {
                let value = match (key.is_map(), theirs) {
                    (true, Some(Value::Object(theirs))) => {
                        let mut merged = theirs.clone();
                        for (k, v) in mine.as_object().into_iter().flatten() {
                            merged.insert(k.clone(), v.clone());
                        }
                        Value::Object(merged)
                    }
                    _ => mine.clone(),
                };
                configuration.insert(name.to_string(), value);
                sources.insert(*key, HarnessSettingSource::Project);
            }
            (None, Some(theirs)) => {
                configuration.insert(name.to_string(), theirs.clone());
                sources.insert(*key, HarnessSettingSource::Global);
            }
            (None, None) => {
                sources.insert(*key, HarnessSettingSource::Default);
            }
        }
    }
    EffectiveHarnessSettings { configuration, sources }
}

/// Validate global harness defaults; an error message or the clean value.
pub fn parse_harness_defaults(value: &Value) -> Result<HarnessSettings, String> {
    let Some(object) = value.as_object() else {
        return Err("harnessDefaults must be an object".to_string());
    };
    if let Some(unknown) = object.keys().find(|key| HarnessSettingKey::from_wire(key).is_none()) {
        return Err(format!("Unknown harness setting \"{unknown}\""));
    }
    let picked = pick_values(value);
    for (key, raw) in object {
        if !raw.is_null() && !picked.contains_key(key) {
            return Err(format!("harnessDefaults.{key} has an invalid value"));
        }
    }
    Ok(serde_json::from_value(Value::Object(picked)).expect("picked settings are well-formed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_values_win_and_maps_merge_per_harness() {
        let global = parse_harness_defaults(&json!({
            "allowedHarnesses": ["claude", "codex"],
            "harnessAccounts": { "claude": "p1", "codex": "p2" },
            "billingMode": "subscription"
        }))
        .unwrap();
        let effective = effective_project_configuration(
            Some(&global),
            &json!({ "accounts": { "claude": " p9 " }, "harnesses": "codex", "theme": "dark" }),
        );
        assert_eq!(effective.configuration["theme"], json!("dark"));
        assert_eq!(effective.configuration["allowedHarnesses"], json!(["codex"]));
        assert_eq!(effective.configuration["harnessAccounts"], json!({ "claude": "p9", "codex": "p2" }));
        assert_eq!(effective.sources[&HarnessSettingKey::BillingMode], HarnessSettingSource::Global);
        assert_eq!(effective.sources[&HarnessSettingKey::AutoRouteModels], HarnessSettingSource::Default);
        assert!(!effective.configuration.contains_key("accounts"));
    }

    #[test]
    fn defaults_reject_unknown_and_invalid_values() {
        assert_eq!(parse_harness_defaults(&json!([])).unwrap_err(), "harnessDefaults must be an object");
        assert_eq!(parse_harness_defaults(&json!({ "nope": 1 })).unwrap_err(), "Unknown harness setting \"nope\"");
        assert_eq!(
            parse_harness_defaults(&json!({ "billingMode": "free" })).unwrap_err(),
            "harnessDefaults.billingMode has an invalid value"
        );
        assert!(parse_harness_defaults(&json!({ "billingMode": null })).is_ok());
    }

    fn global() -> HarnessSettings {
        parse_harness_defaults(&json!({
            "allowedHarnesses": ["claude", "codex"],
            "defaultHarness": "claude",
            "harnessAccounts": { "claude": "prof_personal", "codex": "prof_chatgpt" },
            "harnessModels": { "claude": "claude/opus" },
            "billingMode": "subscription",
            "autoApproveTools": true
        }))
        .unwrap()
    }

    #[test]
    fn a_project_that_sets_nothing_runs_on_the_global_setup() {
        let effective = effective_project_configuration(Some(&global()), &json!({ "planning": { "autonomy": "delegate" } }));
        let config = &effective.configuration;
        assert_eq!(config["allowedHarnesses"], json!(["claude", "codex"]));
        assert_eq!(config["defaultHarness"], json!("claude"));
        assert_eq!(config["billingMode"], json!("subscription"));
        assert_eq!(config["planning"], json!({ "autonomy": "delegate" }), "other configuration is kept");
        assert_eq!(effective.sources[&HarnessSettingKey::DefaultHarness], HarnessSettingSource::Global);
        let policy = crate::views::project_harness_policy(&Value::Object(effective.configuration.clone()));
        assert_eq!(policy.default_harness.as_deref(), Some("claude"));
    }

    #[test]
    fn a_project_override_wins_and_resetting_restores_the_global_value() {
        let effective = effective_project_configuration(Some(&global()), &json!({ "defaultHarness": "codex", "harnessAccounts": { "claude": "prof_work" }, "billing": "credits" }));
        assert_eq!(effective.configuration["defaultHarness"], json!("codex"));
        assert_eq!(effective.configuration["harnessAccounts"], json!({ "claude": "prof_work", "codex": "prof_chatgpt" }));
        assert_eq!(effective.configuration["billingMode"], json!("credits"), "an old key name still counts as an override");
        assert!(!effective.configuration.contains_key("billing"), "old names are folded into the current one");
        assert_eq!(effective.sources[&HarnessSettingKey::HarnessAccounts], HarnessSettingSource::Project);
        let reset = effective_project_configuration(Some(&global()), &json!({ "harnessAccounts": { "claude": "prof_work" } }));
        assert_eq!(reset.configuration["defaultHarness"], json!("claude"));
        assert_eq!(reset.sources[&HarnessSettingKey::DefaultHarness], HarnessSettingSource::Global);
    }

    #[test]
    fn a_project_harness_list_replaces_the_global_one_and_empty_disables_every_harness() {
        assert_eq!(effective_project_configuration(Some(&global()), &json!({ "allowedHarnesses": ["grok"] })).configuration["allowedHarnesses"], json!(["grok"]));
        let none = effective_project_configuration(Some(&global()), &json!({ "harnesses": [] }));
        assert_eq!(none.configuration["allowedHarnesses"], json!([]));
        assert_eq!(none.sources[&HarnessSettingKey::AllowedHarnesses], HarnessSettingSource::Project);
        assert_eq!(pick_harness_settings(&json!({ "harnessAccounts": {} })), HarnessSettings::default(), "an empty map sets nothing");
    }

    #[test]
    fn without_global_defaults_a_project_behaves_as_before() {
        let project = json!({ "allowedHarnesses": "claude, codex", "autoRouteModels": false, "autoApproveTools": true });
        let effective = effective_project_configuration(None, &project);
        assert_eq!(crate::views::project_harness_policy(&Value::Object(effective.configuration.clone())), crate::views::project_harness_policy(&project));
        assert_eq!(effective.configuration["autoApproveTools"], json!(true));
        assert!(parse_harness_defaults(&json!({ "billingMode": "subscription", "defaultHarness": "codex" })).is_ok());
        assert!(parse_harness_defaults(&json!({ "billingMode": "free beer" })).is_err());
    }
}
