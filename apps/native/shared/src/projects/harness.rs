//! A project's harness assignment as the native Harnesses tab edits it: the
//! draft, toggle and save rules of the former workbench `ProjectDetail`.
//! Instances, catalogs and labels come from [`crate::harness`].

use crate::api::{Harness, Runtime};
use crate::harness::policy::AUTO_APPROVE_TOOLS_KEY;
use crate::harness::{
    catalog_for_adapter, model_support, normalize_model, HarnessInstanceOption, HarnessPolicy,
    ModelSupport,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

fn adapter(harness: &Harness) -> &str {
    harness.adapter.as_deref().unwrap_or("")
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
    /// Run on another allowed harness when the chosen one is unavailable.
    pub harness_fallback: bool,
    pub auto_approve_tools: bool,
    /// `""` is the explicit API-credits default; the other value is
    /// `subscription`. The saved label is shown beside the select.
    pub billing_mode: String,
}

impl Default for HarnessDraft {
    fn default() -> Self {
        Self {
            allowed: Vec::new(),
            default_harness: String::new(),
            accounts: BTreeMap::new(),
            models: BTreeMap::new(),
            auto_route_models: true,
            harness_fallback: true,
            auto_approve_tools: false,
            billing_mode: String::new(),
        }
    }
}

/// What the panel starts from: an unset policy allows every harness, so the
/// draft lists every one the control plane knows (`known`), offline or not.
/// Seeding it with the ready ones only would make a list that leaves out an
/// offline harness look like "all", and saving it would enable that harness.
fn initial_allowed(policy: &HarnessPolicy, known: &[String]) -> Vec<String> {
    let raw: Vec<String> = match &policy.allowed {
        Some(list) => list.clone(),
        None => known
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

/// Every harness adapter the control plane lists, ready or not: what an
/// unset ("every harness") policy stands for.
pub fn known_adapters(harnesses: &[Harness]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for harness in harnesses {
        let name = adapter(harness);
        if !name.is_empty() && !out.iter().any(|seen| seen == name) {
            out.push(name.to_owned());
        }
    }
    out
}

impl HarnessDraft {
    /// `known` is every adapter the control plane lists ([`known_adapters`]).
    pub fn initial(policy: &HarnessPolicy, known: &[String]) -> Self {
        Self {
            allowed: initial_allowed(policy, known),
            default_harness: policy.default_harness.clone().unwrap_or_default(),
            accounts: policy.accounts.clone(),
            models: policy.models.clone(),
            auto_route_models: policy.auto_route_models,
            harness_fallback: policy.harness_fallback,
            auto_approve_tools: policy.auto_approve_tools,
            billing_mode: policy.billing_mode.clone().unwrap_or_default(),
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

    /// Whether `option` is the account the project runs its harness on: the
    /// one it assigned, or, with none assigned, the harness's first account
    /// in `options`, which is the one the control plane then uses.
    pub fn selected(
        &self,
        option: &HarnessInstanceOption,
        options: &[HarnessInstanceOption],
    ) -> bool {
        if !self.allows(&option.adapter) {
            return false;
        }
        match self.accounts.get(&option.adapter) {
            Some(assigned) => Some(assigned.as_str()) == option.profile_id.as_deref(),
            None => options
                .iter()
                .find(|other| other.adapter == option.adapter)
                .is_some_and(|first| first.key == option.key),
        }
    }

    /// Checking an account assigns its harness and pins the account;
    /// unchecking is only possible on the selected account, so clicking a
    /// sibling never disables the harness by accident.
    pub fn toggle(
        &mut self,
        option: &HarnessInstanceOption,
        checked: bool,
        options: &[HarnessInstanceOption],
    ) {
        let adapter = option.adapter.clone();
        if !checked {
            if !self.selected(option, options) {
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
        if let Some(profile) = option.profile_id.as_deref().filter(|p| !p.is_empty()) {
            self.accounts.insert(adapter, profile.to_owned());
        }
    }

    /// Adds every ready harness; harnesses that are offline keep their choice.
    pub fn enable_all(&mut self, ready_adapters: &[String]) {
        for adapter in ready_adapters {
            if !self.allows(adapter) {
                self.allowed.push(adapter.clone());
            }
        }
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

    pub fn dirty(&self, policy: &HarnessPolicy, known: &[String]) -> bool {
        let initial = sorted(&initial_allowed(policy, known));
        initial != sorted(&self.allowed)
            || self.default_harness != policy.default_harness.clone().unwrap_or_default()
            || self.auto_route_models != policy.auto_route_models
            || self.harness_fallback != policy.harness_fallback
            || self.auto_approve_tools != policy.auto_approve_tools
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

/// Harness names whose chosen model the live list no longer reports.
pub fn unsupported_models(
    draft: &HarnessDraft,
    ready: &[&Harness],
    harnesses: &[Harness],
    runtimes: &[Runtime],
) -> Vec<String> {
    ready
        .iter()
        .filter(|h| draft.allows(adapter(h)))
        .filter(|h| {
            let catalog = catalog_for_adapter(harnesses, runtimes, adapter(h));
            matches!(
                model_support(adapter(h), draft.model(adapter(h)), &catalog),
                ModelSupport::Unsupported(_)
            )
        })
        .map(|h| h.name.clone())
        .collect()
}

/// What Save writes, and the draft that matches it afterwards.
///
/// Harnesses the draft allows but that are offline now are kept, and so are
/// accounts of an offline harness: a temporary outage must not erase the
/// policy. A harness the draft does not allow is never written, so it stays
/// disabled however long it is offline.
pub fn save(
    configuration: &Map<String, Value>,
    draft: &HarnessDraft,
    ready: &[&Harness],
) -> (Map<String, Value>, HarnessDraft) {
    let adapters = ready_adapters(ready);
    let mut allowed: Vec<String> = adapters
        .iter()
        .filter(|a| draft.allows(a))
        .cloned()
        .collect();
    for configured in &draft.allowed {
        if !allowed.contains(configured) {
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
    next.insert("harnessFallback".into(), json!(draft.harness_fallback));
    // A worker or PM harness pin the project no longer allows is dropped with its model, as the
    // default harness is: otherwise every investigation and PM turn keeps asking for it.
    if let Some(Value::Object(planning)) = next.get_mut("planning") {
        for (adapter_key, model_key) in [("workerAdapter", "workerModel"), ("adapter", "model")] {
            let pinned = planning.get(adapter_key).and_then(Value::as_str).map(str::to_owned);
            if pinned.is_some_and(|pinned| !pinned.is_empty() && pinned != crate::harness::SCRIPTED && !allowed.contains(&pinned)) {
                planning.remove(adapter_key);
                planning.remove(model_key);
            }
        }
    }
    next.insert(
        AUTO_APPROVE_TOOLS_KEY.into(),
        json!(draft.auto_approve_tools),
    );
    // An empty choice means "API credits" and is stored by removing the key,
    // so a project never carries an ambiguous billing value.
    next.remove("billing");
    if draft.billing_mode == "subscription" || draft.billing_mode == "credits" {
        next.insert("billingMode".into(), json!(draft.billing_mode));
    } else {
        next.remove("billingMode");
    }
    let saved = HarnessDraft {
        allowed,
        default_harness: default_harness.unwrap_or_default(),
        accounts,
        models,
        auto_route_models: draft.auto_route_models,
        harness_fallback: draft.harness_fallback,
        auto_approve_tools: draft.auto_approve_tools,
        billing_mode: draft.billing_mode.clone(),
    };
    (next, saved)
}

/// The harness settings a project can override, as stored keys.
pub const OVERRIDABLE_KEYS: [&str; 8] = [
    "allowedHarnesses",
    "defaultHarness",
    "harnessAccounts",
    "harnessModels",
    "autoRouteModels",
    "harnessFallback",
    "billingMode",
    AUTO_APPROVE_TOOLS_KEY,
];

/// What the tab calls a setting.
pub fn setting_label(key: &str) -> &'static str {
    match key {
        "allowedHarnesses" => "Harnesses",
        "defaultHarness" => "Default harness",
        "harnessAccounts" => "Accounts",
        "harnessModels" => "Models",
        "autoRouteModels" => "Model routing",
        "harnessFallback" => "Harness fallback",
        "billingMode" => "How runs pay",
        _ => "Tool auto-approval",
    }
}

/// A draft's value for one setting, comparable with an inherited one. The
/// harness list is compared whole, offline harnesses included: comparing only
/// the ready ones would drop an override that disables an offline harness.
fn draft_value(draft: &HarnessDraft, key: &str) -> Value {
    match key {
        "allowedHarnesses" => json!(sorted(&draft.allowed)),
        "defaultHarness" => json!(draft.configured_default().unwrap_or("")),
        "harnessAccounts" => json!(draft.accounts),
        "harnessModels" => json!(draft.models),
        "autoRouteModels" => json!(draft.auto_route_models),
        "harnessFallback" => json!(draft.harness_fallback),
        "billingMode" => json!(if draft.billing_mode == "subscription" {
            "subscription"
        } else {
            "credits"
        }),
        _ => json!(draft.auto_approve_tools),
    }
}

/// The draft a scope starts from when it sets nothing itself.
fn inherited_draft(inherited: &HarnessPolicy, known: &[String]) -> HarnessDraft {
    HarnessDraft::initial(inherited, known)
}

/// Settings where the draft differs from what the project would inherit.
pub fn overridden_keys(
    draft: &HarnessDraft,
    inherited: &HarnessPolicy,
    known: &[String],
) -> Vec<&'static str> {
    let base = inherited_draft(inherited, known);
    OVERRIDABLE_KEYS
        .into_iter()
        .filter(|key| match *key {
            // Maps override per harness: any entry that differs counts.
            "harnessAccounts" | "harnessModels" => {
                let (mine, theirs) = if *key == "harnessAccounts" {
                    (&draft.accounts, &base.accounts)
                } else {
                    (&draft.models, &base.models)
                };
                mine.iter()
                    .any(|(adapter, value)| theirs.get(adapter) != Some(value))
            }
            _ => draft_value(draft, key) != draft_value(&base, key),
        })
        .collect()
}

/// Put one setting back to the inherited value.
pub fn reset_key(draft: &mut HarnessDraft, key: &str, inherited: &HarnessPolicy, known: &[String]) {
    let base = inherited_draft(inherited, known);
    match key {
        "allowedHarnesses" => draft.allowed = base.allowed,
        "defaultHarness" => draft.default_harness = base.default_harness,
        "harnessAccounts" => draft.accounts = base.accounts,
        "harnessModels" => draft.models = base.models,
        "autoRouteModels" => draft.auto_route_models = base.auto_route_models,
        "harnessFallback" => draft.harness_fallback = base.harness_fallback,
        "billingMode" => draft.billing_mode = base.billing_mode,
        _ => draft.auto_approve_tools = base.auto_approve_tools,
    }
}

/// What a scope stores: only the settings that differ from what it inherits
/// (map settings keep only their differing entries). A setting equal to the
/// inherited value is removed, which is how Reset is saved. A project
/// inherits the global defaults; the defaults inherit the built-in values
/// ([`HarnessPolicy::default`]). `known` is [`known_adapters`].
pub fn save_overrides(
    stored: &Map<String, Value>,
    inherited: &HarnessPolicy,
    draft: &HarnessDraft,
    ready: &[&Harness],
    known: &[String],
) -> (Map<String, Value>, HarnessDraft) {
    let (mut next, saved) = save(stored, draft, ready);
    let overridden = overridden_keys(&saved, inherited, known);
    let base = inherited_draft(inherited, known);
    for key in OVERRIDABLE_KEYS {
        if !overridden.contains(&key) {
            next.remove(key);
            continue;
        }
        let (mine, theirs) = match key {
            "harnessAccounts" => (&saved.accounts, &base.accounts),
            "harnessModels" => (&saved.models, &base.models),
            _ => continue,
        };
        let differing: BTreeMap<&String, &String> = mine
            .iter()
            .filter(|(adapter, value)| theirs.get(*adapter) != Some(value))
            .collect();
        next.insert(key.into(), json!(differing));
    }
    // "API credits" is the built-in default; an override to it is stored explicitly.
    if overridden.contains(&"billingMode") {
        next.insert(
            "billingMode".into(),
            json!(if saved.billing_mode == "subscription" {
                "subscription"
            } else {
                "credits"
            }),
        );
    }
    (next, saved)
}

/// The configuration with auto-approve switched on or off and everything else
/// kept; the composer's toggle saves this without opening the harness editor.
pub fn with_auto_approve(
    configuration: &Map<String, Value>,
    on: bool,
) -> Map<String, Value> {
    let mut next = configuration.clone();
    next.insert(AUTO_APPROVE_TOOLS_KEY.into(), json!(on));
    next
}

/// `project.update` with the new configuration, as the web posts it.
pub fn save_payload(project_id: &str, configuration: Map<String, Value>) -> Value {
    json!({ "projectId": project_id, "configuration": configuration })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HarnessInstance, HarnessModel, ModelCatalog};
    use crate::harness::instances::tests::account;
    use crate::harness::{harness_instance_options, ready_harnesses};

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
                    account: Some(format!("{p} account")),
                    profile_id: Some((*p).into()),
                    ..Default::default()
                })
                .collect(),
            profiles: profiles.iter().map(|p| account(p, p)).collect(),
            models: Some(ModelCatalog {
                status: "ok".into(),
                models: vec![HarnessModel {
                    id: "opus".into(),
                    label: "Opus".into(),
                    default: true,
                    ..Default::default()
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
    fn an_unset_policy_starts_with_every_ready_harness() {
        let ready_list = [
            harness("claude-code", "claude", &["main"]),
            harness("codex", "codex", &["main"]),
        ];
        let ready = ready_harnesses(&ready_list);
        let adapters = ready_adapters(&ready);
        let policy = HarnessPolicy::default();
        let draft = HarnessDraft::initial(&policy, &adapters);
        assert_eq!(draft.allowed, ["claude", "codex"]);
        assert!(!draft.dirty(&policy, &adapters));
    }

    #[test]
    fn each_account_is_a_card_and_one_account_per_harness_is_assigned() {
        let ready_list = [harness("claude-code", "claude", &["work", "home"])];
        let options = harness_instance_options(&ready_list, &HarnessPolicy::default());
        let titles: Vec<_> = options.iter().map(|o| o.account.clone()).collect();
        assert_eq!(titles, ["work account", "home account"]);

        let adapters = ready_adapters(&ready_harnesses(&ready_list));
        let policy = HarnessPolicy::read(&config(json!({ "allowedHarnesses": [] })));
        let mut draft = HarnessDraft::initial(&policy, &adapters);
        assert!(options.iter().all(|o| !draft.selected(o, &options)));

        draft.toggle(&options[1], true, &options);
        assert!(draft.selected(&options[1], &options));
        assert!(!draft.selected(&options[0], &options));
        assert!(draft.dirty(&policy, &adapters));
        assert_eq!(
            draft.accounts.get("claude").map(String::as_str),
            Some("home")
        );
        draft.toggle(&options[0], true, &options);
        assert!(draft.selected(&options[0], &options));
        assert!(!draft.selected(&options[1], &options));
        // Unchecking a sibling that is not selected does nothing.
        draft.toggle(&options[1], false, &options);
        assert!(draft.allows("claude"));
        draft.default_harness = "claude".into();
        draft.toggle(&options[0], false, &options);
        assert!(!draft.allows("claude"));
        assert!(draft.accounts.is_empty());
        assert!(draft.default_harness.is_empty());
    }

    #[test]
    fn an_allowed_harness_with_no_assigned_account_runs_on_its_first() {
        let ready_list = [harness("claude-code", "claude", &["work", "home"])];
        let options = harness_instance_options(&ready_list, &HarnessPolicy::default());
        let adapters = ready_adapters(&ready_harnesses(&ready_list));
        let draft = HarnessDraft::initial(&HarnessPolicy::default(), &adapters);
        assert!(draft.accounts.is_empty());
        assert!(draft.selected(&options[0], &options));
        assert!(!draft.selected(&options[1], &options));
    }

    #[test]
    fn save_keeps_offline_harnesses_and_drops_vanished_accounts() {
        let ready_list = [harness("claude-code", "claude", &["work"])];
        let ready = ready_harnesses(&ready_list);
        let configuration = config(json!({
            "allowedHarnesses": ["claude", "opencode"],
            "defaultAdapter": "claude",
            "harnessAccounts": { "claude": "gone", "opencode": "remote" },
            "theme": "dark",
        }));
        let policy = HarnessPolicy::read(&configuration);
        let mut draft = HarnessDraft::initial(&policy, &ready_adapters(&ready));
        draft.set_model("claude", "claude/opus");
        let (next, saved) = save(&configuration, &draft, &ready);
        assert_eq!(next["allowedHarnesses"], json!(["claude", "opencode"]));
        assert_eq!(next["defaultHarness"], json!("claude"));
        assert_eq!(next["harnessAccounts"], json!({ "opencode": "remote" }));
        assert_eq!(next["harnessModels"], json!({ "claude": "opus" }));
        assert_eq!(next["theme"], json!("dark"));
        assert!(!next.contains_key("defaultAdapter"));
        assert_eq!(next["autoApproveTools"], json!(false));
        assert_eq!(saved.models.get("claude").map(String::as_str), Some("opus"));

        draft.default_harness.clear();
        let (next, _) = save(&configuration, &draft, &ready);
        assert_eq!(next["defaultHarness"], json!(null));
        assert_eq!(
            save_payload("proj-1", next.clone()),
            json!({ "projectId": "proj-1", "configuration": next })
        );
    }

    #[test]
    fn the_composer_toggle_changes_only_auto_approve() {
        let configuration = config(json!({ "theme": "dark", "autoApproveTools": false }));
        let on = with_auto_approve(&configuration, true);
        assert_eq!(on["theme"], json!("dark"));
        assert!(HarnessPolicy::read(&on).auto_approve_tools);
        assert!(!HarnessPolicy::read(&with_auto_approve(&on, false)).auto_approve_tools);
        assert!(HarnessPolicy::read(&with_auto_approve(&Map::new(), true)).auto_approve_tools);
    }

    #[test]
    fn auto_approve_is_off_until_switched_on_and_saves_with_the_policy() {
        let ready_list = [harness("claude-code", "claude", &["main"])];
        let ready = ready_harnesses(&ready_list);
        let configuration = config(json!({ "theme": "dark" }));
        let policy = HarnessPolicy::read(&configuration);
        assert!(!policy.auto_approve_tools);
        let adapters = ready_adapters(&ready);
        let mut draft = HarnessDraft::initial(&policy, &adapters);
        assert!(!draft.dirty(&policy, &adapters));
        draft.auto_approve_tools = true;
        assert!(draft.dirty(&policy, &adapters));
        let (next, saved) = save(&configuration, &draft, &ready);
        assert_eq!(next["autoApproveTools"], json!(true));
        assert!(saved.auto_approve_tools);
        assert!(HarnessPolicy::read(&next).auto_approve_tools);
        assert!(
            !HarnessPolicy::read(&config(json!({ "autoApproveTools": "yes" }))).auto_approve_tools
        );
    }

    #[test]
    fn stale_accounts_name_their_harness() {
        let ready_list = [harness("claude-code", "claude", &["work"])];
        let ready = ready_harnesses(&ready_list);
        let mut draft = HarnessDraft::default();
        draft.accounts.insert("claude".into(), "gone".into());
        draft.accounts.insert("offline".into(), "x".into());
        assert_eq!(stale_accounts(&draft, &ready), ["claude-code name"]);
    }

    #[test]
    fn an_unsupported_saved_model_is_named_until_it_is_changed() {
        let list = [harness("claude-code", "claude", &["main"])];
        let ready = ready_harnesses(&list);
        let mut draft = HarnessDraft {
            allowed: vec!["claude".into()],
            ..Default::default()
        };
        draft.set_model("claude", "haiku");
        assert_eq!(
            unsupported_models(&draft, &ready, &list, &[]),
            ["claude-code name"]
        );
        draft.set_model("claude", "opus");
        assert!(unsupported_models(&draft, &ready, &list, &[]).is_empty());
        draft.set_model("claude", "");
        assert!(draft.models.is_empty());
    }

    #[test]
    fn a_project_stores_only_what_differs_from_the_global_defaults() {
        let ready_list = [
            harness("claude", "claude", &["prof_home", "prof_work"]),
            harness("codex", "codex", &["prof_gpt"]),
        ];
        let ready: Vec<&Harness> = ready_list.iter().collect();
        let adapters = ready_adapters(&ready);
        let global = HarnessPolicy::read(&config(json!({
            "defaultHarness": "claude",
            "harnessAccounts": {"claude": "prof_home", "codex": "prof_gpt"},
            "billingMode": "subscription",
        })));
        // A project that changes nothing stores nothing.
        let untouched = HarnessDraft::initial(&global, &adapters);
        assert!(overridden_keys(&untouched, &global, &adapters).is_empty());
        let stored = config(json!({"planning": {"autonomy": "delegate"}}));
        let (next, _) = save_overrides(&stored, &global, &untouched, &ready, &adapters);
        assert_eq!(
            next, stored,
            "other configuration is kept and no harness key is written"
        );

        // Pinning one account and paying with credits stores just those.
        let mut draft = untouched.clone();
        draft.accounts.insert("claude".into(), "prof_work".into());
        draft.billing_mode = "credits".into();
        let overridden = overridden_keys(&draft, &global, &adapters);
        assert_eq!(overridden, vec!["harnessAccounts", "billingMode"]);
        let (next, _) = save_overrides(&stored, &global, &draft, &ready, &adapters);
        assert_eq!(
            next.get("harnessAccounts"),
            Some(&json!({"claude": "prof_work"})),
            "only the differing entry"
        );
        assert_eq!(next.get("billingMode"), Some(&json!("credits")));
        assert_eq!(next.get("defaultHarness"), None);

        // Reset puts the inherited value back, and saving removes the override.
        reset_key(&mut draft, "harnessAccounts", &global, &adapters);
        assert_eq!(
            overridden_keys(&draft, &global, &adapters),
            vec!["billingMode"]
        );
        let (next, _) = save_overrides(&stored, &global, &draft, &ready, &adapters);
        assert_eq!(next.get("harnessAccounts"), None);
    }

    #[test]
    fn a_disabled_harness_stays_disabled_when_saved_while_it_is_offline() {
        // After a restart codex is listed but not ready yet; the project
        // disabled it earlier and now saves an unrelated change.
        let mut codex = harness("codex", "codex", &["prof_gpt"]);
        codex.status = "missing".into();
        let list = [harness("claude", "claude", &["prof_home"]), codex];
        let ready = ready_harnesses(&list);
        let known = known_adapters(&list);
        assert_eq!(known, ["claude", "codex"]);
        let stored = config(json!({ "allowedHarnesses": ["claude"] }));
        let global = HarnessPolicy::default();
        let mut draft = HarnessDraft::initial(&HarnessPolicy::read(&stored), &known);
        draft.auto_approve_tools = true;
        let (next, _) = save_overrides(&stored, &global, &draft, &ready, &known);
        assert_eq!(next["allowedHarnesses"], json!(["claude"]));
        assert!(!HarnessPolicy::read(&next).allows_harness("codex"));
    }

    #[test]
    fn an_offline_harness_the_project_allows_is_kept_and_reset_inherits_every_harness() {
        let mut codex = harness("codex", "codex", &["prof_gpt"]);
        codex.status = "missing".into();
        let list = [harness("claude", "claude", &["prof_home"]), codex];
        let ready = ready_harnesses(&list);
        let known = known_adapters(&list);
        let global = HarnessPolicy::default();
        // Nothing stored: every harness, offline ones included, and saving keeps it unset.
        let untouched = HarnessDraft::initial(&global, &known);
        assert_eq!(untouched.allowed, ["claude", "codex"]);
        let (next, _) = save_overrides(&Map::new(), &global, &untouched, &ready, &known);
        assert!(!next.contains_key("allowedHarnesses"));
        // "Enable all" adds the ready harnesses and keeps an offline choice.
        let mut draft = HarnessDraft { allowed: vec!["codex".into()], ..untouched.clone() };
        draft.enable_all(&ready_adapters(&ready));
        assert_eq!(sorted(&draft.allowed), ["claude", "codex"]);
        // Reset puts "every harness" back and stores no list.
        let stored = config(json!({ "allowedHarnesses": ["claude"] }));
        let mut draft = HarnessDraft::initial(&HarnessPolicy::read(&stored), &known);
        assert_eq!(overridden_keys(&draft, &global, &known), vec!["allowedHarnesses"]);
        reset_key(&mut draft, "allowedHarnesses", &global, &known);
        let (next, _) = save_overrides(&stored, &global, &draft, &ready, &known);
        assert!(!next.contains_key("allowedHarnesses"));
    }

    #[test]
    fn the_global_defaults_store_only_what_differs_from_the_built_in_values() {
        let list = [harness("claude", "claude", &["prof_home"]), harness("codex", "codex", &["prof_gpt"])];
        let ready = ready_harnesses(&list);
        let known = known_adapters(&list);
        let builtin = HarnessPolicy::default();
        let mut draft = HarnessDraft::initial(&builtin, &known);
        let (next, _) = save_overrides(&Map::new(), &builtin, &draft, &ready, &known);
        // No empty account or model map is sent: the API refuses those.
        assert!(!next.contains_key("allowedHarnesses"));
        assert!(!next.contains_key("harnessAccounts"));
        assert!(!next.contains_key("harnessModels"));
        let options = harness_instance_options(&list, &builtin);
        draft.toggle(&options[1], false, &options);
        let (next, _) = save_overrides(&Map::new(), &builtin, &draft, &ready, &known);
        assert_eq!(next["allowedHarnesses"], json!(["claude"]));
    }

    #[test]
    fn enable_all_and_clear_match_the_web_buttons() {
        let mut draft = HarnessDraft {
            allowed: vec![],
            default_harness: "claude".into(),
            accounts: [("claude".to_owned(), "work".to_owned())].into(),
            models: BTreeMap::new(),
            auto_route_models: true,
            harness_fallback: true,
            auto_approve_tools: false,
            billing_mode: String::new(),
        };
        draft.enable_all(&["claude".into(), "codex".into()]);
        assert_eq!(draft.allowed, ["claude", "codex"]);
        assert_eq!(draft.configured_default(), Some("claude"));
        draft.clear();
        assert!(draft.allowed.is_empty() && draft.accounts.is_empty());
        assert_eq!(draft.configured_default(), None);
    }

    #[test]
    fn the_fallback_switch_is_on_by_default_and_saved_with_the_policy() {
        let mut draft = HarnessDraft::default();
        assert!(draft.harness_fallback);
        draft.harness_fallback = false;
        let (next, saved) = save(&Map::new(), &draft, &[]);
        assert_eq!(next["harnessFallback"], json!(false));
        assert!(!saved.harness_fallback);
        assert!(!HarnessPolicy::read(&next).harness_fallback);
    }

    #[test]
    fn saving_drops_a_planning_pin_the_project_does_not_allow() {
        let draft = HarnessDraft { allowed: vec!["claude".into()], ..HarnessDraft::default() };
        let stored = json!({ "planning": { "workerAdapter": "dsh", "workerModel": "x", "adapter": "claude", "model": "opus", "maxWorkers": 2 } });
        let (next, _) = save(stored.as_object().unwrap(), &draft, &[]);
        assert_eq!(next["planning"], json!({ "adapter": "claude", "model": "opus", "maxWorkers": 2 }));
    }
}
