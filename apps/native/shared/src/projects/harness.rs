//! A project's harness assignment, as the web's Harnesses tab edits it:
//! `projectHarnessPolicy` / `normalizeHarnessModel` from
//! `packages/contracts`, `modelSupport` from `apps/web/src/lib/models.ts`,
//! and the draft, toggle and save rules of `ProjectDetail.tsx`.

use crate::api::{Harness, HarnessInstance, ModelCatalog};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// `HARNESS_DEFAULT_MODEL`: the explicit "use the harness's configured model".
pub const HARNESS_DEFAULT_MODEL: &str = "default";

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
}

impl Default for HarnessPolicy {
    fn default() -> Self {
        Self {
            allowed: None,
            default_harness: None,
            accounts: BTreeMap::new(),
            models: BTreeMap::new(),
            auto_route_models: true,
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
        let auto_route_models =
            match pick(&["autoRouteModels", "autoRoute"]).and_then(Value::as_bool) {
                Some(value) => value,
                None => true,
            };
        Self {
            allowed: string_list(pick(&["allowedHarnesses", "harnesses", "allowedAdapters"])),
            default_harness,
            accounts: string_map(pick(&["harnessAccounts", "accounts"])),
            models: string_map(pick(&["harnessModels", "models"])),
            auto_route_models,
        }
    }
}

pub fn is_harness_default_model(value: &str) -> bool {
    let raw = value.trim();
    if raw.is_empty() {
        return false;
    }
    let tail = raw.rsplit('/').next().unwrap_or(raw);
    tail == HARNESS_DEFAULT_MODEL || tail == "harness-default"
}

/// An empty value is "not chosen", which differs from the harness default.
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

/// `readyHarnesses`: detected, healthy and implemented.
pub fn ready_harnesses(harnesses: &[Harness]) -> Vec<&Harness> {
    harnesses
        .iter()
        .filter(|h| h.status == "ready" && h.adapter.as_deref().is_some_and(|a| !a.is_empty()))
        .collect()
}

fn adapter(harness: &Harness) -> &str {
    harness.adapter.as_deref().unwrap_or("")
}

/// The ambient identity is always assignable, but a runtime hides it once
/// accounts are imported; the panel adds a row for it (`ambientInstance`).
fn ambient_instance(harness: &Harness) -> HarnessInstance {
    HarnessInstance {
        id: format!("{}:ambient", harness.id),
        harness_id: harness.id.clone(),
        runtime_id: harness.runtime_id.clone(),
        name: "Ambient config".to_owned(),
        ..Default::default()
    }
}

/// One card on the Harnesses tab: a harness and one of its instances.
#[derive(Debug, Clone)]
pub struct InstanceOption<'a> {
    pub harness: &'a Harness,
    pub instance: HarnessInstance,
}

impl InstanceOption<'_> {
    pub fn adapter(&self) -> &str {
        adapter(self.harness)
    }

    pub fn profile_id(&self) -> &str {
        self.instance.profile_id.as_deref().unwrap_or("")
    }

    pub fn title(&self) -> &str {
        if self.profile_id().is_empty() {
            "Ambient config"
        } else {
            &self.instance.name
        }
    }

    /// `Claude Code v1.2 · runtime-1`.
    pub fn sub(&self) -> String {
        let mut text = self.harness.name.clone();
        if let Some(version) = &self.harness.version {
            text.push_str(&format!(" v{version}"));
        }
        if let Some(runtime) = &self.instance.runtime_id {
            text.push_str(&format!(" · {runtime}"));
        }
        text
    }

    pub fn identity(&self) -> &str {
        self.instance
            .account
            .as_deref()
            .or(self.instance.config_path.as_deref())
            .unwrap_or("Uses the ambient sign-in")
    }

    /// The plan, or what the web says when usage is not reported.
    pub fn usage(&self) -> String {
        match self.instance.usage.plan_label() {
            Some(plan) => plan.to_owned(),
            None if self.profile_id().is_empty() => "ambient configuration".to_owned(),
            None => "usage not reported".to_owned(),
        }
    }
}

pub fn instance_options<'a>(ready: &[&'a Harness]) -> Vec<InstanceOption<'a>> {
    ready
        .iter()
        .flat_map(|harness| {
            let has_ambient = harness.instances.iter().any(|i| i.profile_id.is_none());
            let ambient = (!has_ambient).then(|| ambient_instance(harness));
            ambient
                .into_iter()
                .chain(harness.instances.iter().cloned())
                .map(move |instance| InstanceOption { harness, instance })
        })
        .collect()
}

/// The unsaved edit of a project's assignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessDraft {
    pub allowed: Vec<String>,
    /// Empty is "Auto — first allowed harness".
    pub default_harness: String,
    pub accounts: BTreeMap<String, String>,
    pub models: BTreeMap<String, String>,
    pub auto_route_models: bool,
}

impl Default for HarnessDraft {
    fn default() -> Self {
        Self {
            allowed: Vec::new(),
            default_harness: String::new(),
            accounts: BTreeMap::new(),
            models: BTreeMap::new(),
            auto_route_models: true,
        }
    }
}

/// What the panel starts from: an unset policy allows every ready harness.
fn initial_allowed(policy: &HarnessPolicy, ready_adapters: &[String]) -> Vec<String> {
    let raw: Vec<String> = match &policy.allowed {
        Some(list) => list.clone(),
        None => ready_adapters
            .iter()
            .cloned()
            .chain(policy.default_harness.clone())
            .collect(),
    };
    let mut out: Vec<String> = Vec::new();
    for adapter in raw {
        if !out.contains(&adapter) {
            out.push(adapter);
        }
    }
    out
}

fn sorted(list: &[String]) -> Vec<String> {
    let set: BTreeSet<&String> = list.iter().collect();
    set.into_iter().cloned().collect()
}

/// `accountKey` / `modelKey`: the entries for the harnesses in view.
fn visible_entries(map: &BTreeMap<String, String>, adapters: &[String]) -> Vec<(String, String)> {
    map.iter()
        .filter(|(adapter, _)| adapters.contains(adapter))
        .map(|(a, b)| (a.clone(), b.clone()))
        .collect()
}

pub fn ready_adapters(ready: &[&Harness]) -> Vec<String> {
    ready.iter().map(|h| adapter(h).to_owned()).collect()
}

impl HarnessDraft {
    pub fn initial(policy: &HarnessPolicy, ready_adapters: &[String]) -> Self {
        Self {
            allowed: initial_allowed(policy, ready_adapters),
            default_harness: policy.default_harness.clone().unwrap_or_default(),
            accounts: policy.accounts.clone(),
            models: policy.models.clone(),
            auto_route_models: policy.auto_route_models,
        }
    }

    pub fn allows(&self, adapter: &str) -> bool {
        self.allowed.iter().any(|a| a == adapter)
    }

    /// The default, while it is still allowed.
    pub fn configured_default(&self) -> Option<&str> {
        (!self.default_harness.is_empty() && self.allows(&self.default_harness))
            .then_some(self.default_harness.as_str())
    }

    pub fn selected(&self, option: &InstanceOption) -> bool {
        self.allows(option.adapter())
            && self
                .accounts
                .get(option.adapter())
                .map(String::as_str)
                .unwrap_or("")
                == option.profile_id()
    }

    /// Checking an instance assigns its harness and pins its account;
    /// unchecking is only possible on the selected instance, so clicking a
    /// sibling never disables the harness by accident.
    pub fn toggle(&mut self, option: &InstanceOption, checked: bool) {
        let adapter = option.adapter().to_owned();
        if !checked {
            if !self.selected(option) {
                return;
            }
            self.allowed.retain(|a| *a != adapter);
            self.accounts.remove(&adapter);
            if self.default_harness == adapter {
                self.default_harness.clear();
            }
            return;
        }
        if !self.allows(&adapter) {
            self.allowed.push(adapter.clone());
        }
        match option.profile_id() {
            "" => self.accounts.remove(&adapter),
            profile => self.accounts.insert(adapter, profile.to_owned()),
        };
    }

    pub fn enable_all(&mut self, ready_adapters: &[String]) {
        self.allowed = ready_adapters.to_vec();
    }

    pub fn clear(&mut self) {
        self.allowed.clear();
        self.default_harness.clear();
        self.accounts.clear();
    }

    pub fn set_model(&mut self, adapter: &str, value: &str) {
        match normalize_model(value, adapter) {
            Some(model) => self.models.insert(adapter.to_owned(), model),
            None => self.models.remove(adapter),
        };
    }

    pub fn model(&self, adapter: &str) -> &str {
        self.models.get(adapter).map(String::as_str).unwrap_or("")
    }

    pub fn dirty(&self, policy: &HarnessPolicy, ready_adapters: &[String]) -> bool {
        let initial = sorted(&initial_allowed(policy, ready_adapters));
        initial != sorted(&self.allowed)
            || self.default_harness != policy.default_harness.clone().unwrap_or_default()
            || self.auto_route_models != policy.auto_route_models
            || visible_entries(&self.accounts, &initial)
                != visible_entries(&policy.accounts, &initial)
            || visible_entries(&self.models, &initial) != visible_entries(&policy.models, &initial)
    }
}

/// Harnesses whose assigned account is no longer detected.
pub fn stale_accounts(draft: &HarnessDraft, ready: &[&Harness]) -> Vec<String> {
    draft
        .accounts
        .iter()
        .filter_map(|(adapter_name, profile)| {
            let harness = ready.iter().find(|h| adapter(h) == adapter_name)?;
            let detected = harness
                .instances
                .iter()
                .any(|i| i.profile_id.as_deref() == Some(profile.as_str()));
            (!detected).then(|| harness.name.clone())
        })
        .collect()
}

/// `modelSupport`: whether a saved choice is still offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSupport {
    Unset,
    Default,
    /// The live list could not be read, so the value cannot be checked.
    Unknown(String),
    Supported,
    Unsupported(String),
}

pub fn model_support(adapter: &str, value: &str, catalog: Option<&ModelCatalog>) -> ModelSupport {
    if adapter.trim().is_empty() {
        return ModelSupport::Unset;
    }
    let Some(normalized) = normalize_model(value, adapter) else {
        return ModelSupport::Unset;
    };
    if normalized == HARNESS_DEFAULT_MODEL {
        return ModelSupport::Default;
    }
    let models = catalog.map(|c| c.models.as_slice()).unwrap_or(&[]);
    let checked = catalog.is_some_and(|c| c.status == "ok") || !models.is_empty();
    if !checked {
        return ModelSupport::Unknown(format!(
            "The live model list for {adapter} could not be checked, so \"{normalized}\" could not be verified. Retry the list before starting."
        ));
    }
    let supported = models
        .iter()
        .any(|m| m.id == normalized || m.label.to_lowercase() == normalized.to_lowercase());
    if supported {
        return ModelSupport::Supported;
    }
    let stale = if catalog.is_some_and(|c| c.stale) {
        " The list may be stale."
    } else {
        ""
    };
    let alternatives = if models.is_empty() {
        "none are currently reported".to_owned()
    } else {
        models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    ModelSupport::Unsupported(format!(
        "\"{normalized}\" is not currently reported by {adapter}.{stale} Choose one of: {alternatives}"
    ))
}

/// One option of the model picker: the stored value and its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    pub value: String,
    pub label: String,
}

/// The picker's options in the web's order: not set, an unsupported saved
/// value (kept, never substituted), the harness default, then the live list.
pub fn model_options(harness: &Harness, value: &str) -> Vec<ModelOption> {
    let adapter = adapter(harness);
    let catalog = harness.models.as_ref();
    let mut options = vec![ModelOption {
        value: String::new(),
        label: "Not set — auto-routing uses the harness default".to_owned(),
    }];
    let normalized = normalize_model(value, adapter).unwrap_or_default();
    if matches!(
        model_support(adapter, value, catalog),
        ModelSupport::Unsupported(_)
    ) {
        options.push(ModelOption {
            value: normalized.clone(),
            label: format!("{normalized} (unsupported)"),
        });
    }
    options.push(ModelOption {
        value: HARNESS_DEFAULT_MODEL.to_owned(),
        label: format!("Harness default — use the {adapter} configured model"),
    });
    for model in catalog.map(|c| c.models.as_slice()).unwrap_or(&[]) {
        let base = if !model.label.is_empty() && model.label != model.id {
            format!("{} ({})", model.label, model.id)
        } else {
            model.id.clone()
        };
        options.push(ModelOption {
            value: model.id.clone(),
            label: if model.default {
                format!("{base} — reported default")
            } else {
                base
            },
        });
    }
    options
}

/// The catalog line under a picker.
pub fn catalog_note(harness: &Harness) -> String {
    let adapter = adapter(harness);
    match harness.models.as_ref() {
        Some(c) if c.status != "ok" && c.models.is_empty() => format!(
            "Model list unavailable. {}",
            c.detail
                .clone()
                .unwrap_or_else(|| format!("{adapter} could not be queried."))
        ),
        None => format!(
            "Model list unavailable. {} has not reported a live model list yet.",
            harness.name
        ),
        Some(c) if c.stale => {
            format!("Showing the last known list for {adapter}; it may be stale.")
        }
        Some(c) if c.status == "ok" => {
            format!("{} model{}", c.models.len(), super::plural(c.models.len()))
        }
        Some(c) => c
            .detail
            .clone()
            .unwrap_or_else(|| format!("{adapter} did not return a usable model list.")),
    }
}

/// Harness names whose chosen model the live list no longer reports.
pub fn unsupported_models(draft: &HarnessDraft, ready: &[&Harness]) -> Vec<String> {
    ready
        .iter()
        .filter(|h| draft.allows(adapter(h)))
        .filter(|h| {
            matches!(
                model_support(adapter(h), draft.model(adapter(h)), h.models.as_ref()),
                ModelSupport::Unsupported(_)
            )
        })
        .map(|h| h.name.clone())
        .collect()
}

/// What Save writes, and the draft that matches it afterwards.
///
/// Harnesses assigned earlier but offline now are kept, and so are accounts
/// of an offline harness: a temporary outage must not erase the policy.
pub fn save(
    configuration: &Map<String, Value>,
    policy: &HarnessPolicy,
    draft: &HarnessDraft,
    ready: &[&Harness],
) -> (Map<String, Value>, HarnessDraft) {
    let adapters = ready_adapters(ready);
    let mut allowed: Vec<String> = adapters
        .iter()
        .filter(|a| draft.allows(a))
        .cloned()
        .collect();
    for configured in policy.allowed.iter().flatten() {
        if !adapters.contains(configured) && !allowed.contains(configured) {
            allowed.push(configured.clone());
        }
    }
    let default_harness = (!draft.default_harness.is_empty()
        && allowed.contains(&draft.default_harness))
    .then(|| draft.default_harness.clone());
    let accounts: BTreeMap<String, String> = draft
        .accounts
        .iter()
        .filter(|(adapter_name, _)| allowed.contains(adapter_name))
        .filter(|(adapter_name, profile)| {
            match ready.iter().find(|h| adapter(h) == adapter_name.as_str()) {
                Some(h) => h.profiles.iter().any(|p| &p.id == *profile),
                None => true,
            }
        })
        .map(|(a, p)| (a.clone(), p.clone()))
        .collect();
    let models: BTreeMap<String, String> = draft
        .models
        .iter()
        .filter(|(adapter_name, _)| allowed.contains(adapter_name))
        .filter_map(|(a, m)| Some((a.clone(), normalize_model(m, a)?)))
        .collect();

    let mut next = configuration.clone();
    for alias in [
        "harnesses",
        "allowedAdapters",
        "defaultAdapter",
        "accounts",
        "models",
    ] {
        next.remove(alias);
    }
    next.insert("allowedHarnesses".into(), json!(allowed));
    next.insert("defaultHarness".into(), json!(default_harness));
    next.insert("harnessAccounts".into(), json!(accounts));
    next.insert("harnessModels".into(), json!(models));
    next.insert("autoRouteModels".into(), json!(draft.auto_route_models));
    let saved = HarnessDraft {
        allowed,
        default_harness: default_harness.unwrap_or_default(),
        accounts,
        models,
        auto_route_models: draft.auto_route_models,
    };
    (next, saved)
}

/// `project.update` with the new configuration, as the web posts it.
pub fn save_payload(project_id: &str, configuration: Map<String, Value>) -> Value {
    json!({ "projectId": project_id, "configuration": configuration })
}

/// `harness.models.refresh` for one harness.
pub fn refresh_models_payload(harness: &Harness) -> Value {
    let mut payload = Map::new();
    if !harness.id.is_empty() {
        payload.insert("harnessId".into(), json!(harness.id));
    }
    if let Some(runtime) = &harness.runtime_id {
        payload.insert("runtimeId".into(), json!(runtime));
    }
    Value::Object(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HarnessModel, HarnessProfile};

    fn harness(id: &str, adapter_name: &str, profiles: &[&str]) -> Harness {
        Harness {
            id: id.into(),
            name: format!("{id} name"),
            status: "ready".into(),
            adapter: Some(adapter_name.into()),
            instances: profiles
                .iter()
                .map(|p| HarnessInstance {
                    id: format!("{id}:{p}"),
                    name: format!("{p} account"),
                    profile_id: Some((*p).into()),
                    ..Default::default()
                })
                .collect(),
            profiles: profiles
                .iter()
                .map(|p| HarnessProfile {
                    id: (*p).into(),
                    name: (*p).into(),
                    ..Default::default()
                })
                .collect(),
            models: Some(ModelCatalog {
                status: "ok".into(),
                models: vec![HarnessModel {
                    id: "opus".into(),
                    label: "Opus".into(),
                    default: true,
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn config(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn the_policy_reads_canonical_and_legacy_keys() {
        let policy = HarnessPolicy::read(&config(json!({
            "allowedAdapters": "claude, codex,claude, ",
            "defaultAdapter": " codex ",
            "accounts": { "claude": " work ", "bad": 3, " ": "x" },
            "harnessModels": { "claude": "opus" },
        })));
        assert_eq!(policy.allowed, Some(vec!["claude".into(), "codex".into()]));
        assert_eq!(policy.default_harness.as_deref(), Some("codex"));
        assert_eq!(
            policy.accounts.get("claude").map(String::as_str),
            Some("work")
        );
        assert_eq!(policy.accounts.len(), 1);
        assert_eq!(
            policy.models.get("claude").map(String::as_str),
            Some("opus")
        );
        assert_eq!(HarnessPolicy::read(&Map::new()).allowed, None);
        let empty = HarnessPolicy::read(&config(json!({ "allowedHarnesses": [] })));
        assert_eq!(empty.allowed, Some(vec![]));
    }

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
    }

    #[test]
    fn an_unset_policy_starts_with_every_ready_harness() {
        let ready_list = [
            harness("claude-code", "claude", &[]),
            harness("codex", "codex", &[]),
        ];
        let ready: Vec<&Harness> = ready_list.iter().collect();
        let adapters = ready_adapters(&ready);
        let policy = HarnessPolicy::default();
        let draft = HarnessDraft::initial(&policy, &adapters);
        assert_eq!(draft.allowed, ["claude", "codex"]);
        assert!(!draft.dirty(&policy, &adapters));
    }

    #[test]
    fn instances_include_an_ambient_row_and_toggle_one_account_per_harness() {
        let ready_list = [harness("claude-code", "claude", &["work", "home"])];
        let ready: Vec<&Harness> = ready_list.iter().collect();
        let options = instance_options(&ready);
        let titles: Vec<_> = options.iter().map(|o| o.title().to_owned()).collect();
        assert_eq!(titles, ["Ambient config", "work account", "home account"]);

        let adapters = ready_adapters(&ready);
        let policy = HarnessPolicy::read(&config(json!({ "allowedHarnesses": [] })));
        let mut draft = HarnessDraft::initial(&policy, &adapters);
        assert!(options.iter().all(|o| !draft.selected(o)));

        draft.toggle(&options[1], true);
        assert!(draft.selected(&options[1]));
        assert_eq!(
            draft.accounts.get("claude").map(String::as_str),
            Some("work")
        );
        draft.toggle(&options[2], true);
        assert!(!draft.selected(&options[1]));
        assert!(draft.selected(&options[2]));
        // Unchecking a sibling that is not selected does nothing.
        draft.toggle(&options[1], false);
        assert!(draft.allows("claude"));
        draft.default_harness = "claude".into();
        draft.toggle(&options[2], false);
        assert!(!draft.allows("claude"));
        assert!(draft.accounts.is_empty());
        assert!(draft.default_harness.is_empty());
        draft.toggle(&options[0], true);
        assert!(draft.selected(&options[0]));
        assert!(draft.accounts.is_empty());
        assert!(draft.dirty(&policy, &adapters));
    }

    #[test]
    fn save_keeps_offline_harnesses_and_drops_vanished_accounts() {
        let ready_list = [harness("claude-code", "claude", &["work"])];
        let ready: Vec<&Harness> = ready_list.iter().collect();
        let configuration = config(json!({
            "allowedHarnesses": ["claude", "opencode"],
            "defaultAdapter": "claude",
            "harnessAccounts": { "claude": "gone", "opencode": "remote" },
            "theme": "dark",
        }));
        let policy = HarnessPolicy::read(&configuration);
        let mut draft = HarnessDraft::initial(&policy, &ready_adapters(&ready));
        draft.set_model("claude", "claude/opus");
        let (next, saved) = save(&configuration, &policy, &draft, &ready);
        assert_eq!(next["allowedHarnesses"], json!(["claude", "opencode"]));
        assert_eq!(next["defaultHarness"], json!("claude"));
        assert_eq!(next["harnessAccounts"], json!({ "opencode": "remote" }));
        assert_eq!(next["harnessModels"], json!({ "claude": "opus" }));
        assert_eq!(next["theme"], json!("dark"));
        assert!(!next.contains_key("defaultAdapter"));
        assert_eq!(saved.models.get("claude").map(String::as_str), Some("opus"));

        draft.default_harness.clear();
        let (next, _) = save(&configuration, &policy, &draft, &ready);
        assert_eq!(next["defaultHarness"], json!(null));
        assert_eq!(
            save_payload("proj-1", next.clone()),
            json!({ "projectId": "proj-1", "configuration": next })
        );
    }

    #[test]
    fn stale_accounts_name_their_harness() {
        let ready_list = [harness("claude-code", "claude", &["work"])];
        let ready: Vec<&Harness> = ready_list.iter().collect();
        let mut draft = HarnessDraft::default();
        draft.accounts.insert("claude".into(), "gone".into());
        draft.accounts.insert("offline".into(), "x".into());
        assert_eq!(stale_accounts(&draft, &ready), ["claude-code name"]);
    }

    #[test]
    fn model_support_never_substitutes_a_removed_model() {
        let h = harness("claude-code", "claude", &[]);
        assert_eq!(
            model_support("claude", "", h.models.as_ref()),
            ModelSupport::Unset
        );
        assert_eq!(
            model_support("claude", "default", h.models.as_ref()),
            ModelSupport::Default
        );
        assert_eq!(
            model_support("claude", "OPUS", h.models.as_ref()),
            ModelSupport::Supported
        );
        assert!(matches!(
            model_support("claude", "haiku", h.models.as_ref()),
            ModelSupport::Unsupported(message) if message.contains("Choose one of: opus")
        ));
        assert!(matches!(
            model_support("claude", "haiku", None),
            ModelSupport::Unknown(_)
        ));

        let options = model_options(&h, "haiku");
        let labels: Vec<_> = options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Not set — auto-routing uses the harness default",
                "haiku (unsupported)",
                "Harness default — use the claude configured model",
                "Opus (opus) — reported default",
            ]
        );
        let mut draft = HarnessDraft {
            allowed: vec!["claude".into()],
            ..Default::default()
        };
        draft.set_model("claude", "haiku");
        assert_eq!(unsupported_models(&draft, &[&h]), ["claude-code name"]);
        draft.set_model("claude", "");
        assert!(draft.models.is_empty());
    }

    #[test]
    fn enable_all_and_clear_match_the_web_buttons() {
        let mut draft = HarnessDraft {
            allowed: vec![],
            default_harness: "claude".into(),
            accounts: [("claude".to_owned(), "work".to_owned())].into(),
            models: BTreeMap::new(),
            auto_route_models: true,
        };
        draft.enable_all(&["claude".into(), "codex".into()]);
        assert_eq!(draft.allowed, ["claude", "codex"]);
        assert_eq!(draft.configured_default(), Some("claude"));
        draft.clear();
        assert!(draft.allowed.is_empty() && draft.accounts.is_empty());
        assert_eq!(draft.configured_default(), None);
    }

    #[test]
    fn refresh_names_the_harness_and_its_runtime() {
        let mut h = harness("claude-code", "claude", &[]);
        h.runtime_id = Some("rt-1".into());
        assert_eq!(
            refresh_models_payload(&h),
            json!({ "harnessId": "claude-code", "runtimeId": "rt-1" })
        );
    }
}
