//! One harness/model selection for every surface: an instance (harness ×
//! account) and a model, with its defaults, validation and request fields,
//! and the [`PickerView`] the GPUI picker renders. A surface differs only in
//! its [`PickerSpec`].

use super::catalog::{
    catalog_for_adapter, model_options, model_short_label, model_support, refresh_label,
    status_notes, ModelSupport, NoteTone,
};
use super::instances::{
    harness_accounts, harness_instance_key, harness_instance_options, run_label,
    short_instance_labels, HarnessInstanceOption,
};
use super::policy::HarnessPolicy;
use super::{harness_for, normalize_model, HARNESS_DEFAULT_MODEL, SCRIPTED};
use crate::api::{Harness, ModelCatalog, Runtime};
use std::collections::BTreeMap;

/// The instance row a selection holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum InstanceChoice {
    /// The surface's default: "Project default", "Auto", "Same as this run".
    #[default]
    Default,
    /// A harness instance, by `harnessInstanceKey`.
    Instance(String),
    Scripted,
}

/// How the harness default travels: `default`, or `adapter/default` where
/// the server would otherwise read it as another harness's model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelWire {
    Bare,
    Qualified,
}

/// What one surface offers.
#[derive(Debug, Clone)]
pub struct PickerSpec {
    pub default_label: Option<String>,
    /// The harness the default row's models belong to; `None` leaves the
    /// model to the server.
    pub default_adapter: Option<String>,
    /// Shown instead of the model select while the default row is chosen.
    pub default_hint: Option<String>,
    pub scripted_label: Option<String>,
    pub scripted_hint: Option<String>,
    /// Only this harness's accounts, whatever the project allows.
    pub accounts_of: Option<String>,
    /// The empty model row; `Some` makes "not set" a choice of its own.
    pub not_set_label: Option<String>,
    /// The model a newly chosen instance starts on when the project saves none.
    pub reset_model: String,
    pub wire: ModelWire,
}

pub const PROJECT_DEFAULT: &str = "Project default";
pub const AUTO_LABEL: &str = "Auto — route to a detected harness";
pub const AUTO_HINT: &str = "Auto-routing chooses the harness when the task starts, then asks Jev to pick a model from that harness's live list. If Jev is unavailable, the harness default is used and the fallback is recorded.";
pub const SCRIPTED_TASK_LABEL: &str = "Scripted (deterministic, no LLM)";
pub const SCRIPTED_FORK_LABEL: &str = "Scripted (deterministic)";
pub const SCRIPTED_HINT: &str = "The scripted adapter is deterministic and does not use a model.";
pub const NOT_SET_ROUTED: &str = "Auto — let routing choose a model";
pub const TASK_CHOICE_HINT: &str = "The project worker default applies when this ticket starts. Pinning a harness and model here records the choice for its next run; it never starts, approves or retries anything.";
pub const NODE_CHOICE_HINT: &str = "Choosing a harness saves it with the workflow and this step runs on it. An unavailable choice stops the step and says why; it never falls back to another harness.";
pub const NOT_SET_PROJECT: &str = "Not set — auto-routing uses the harness default";

impl PickerSpec {
    /// A chat composer: the project default, then each instance the project
    /// allows; the server resolves the default's harness and model.
    pub fn chat() -> Self {
        Self {
            default_label: Some(PROJECT_DEFAULT.to_owned()),
            default_adapter: None,
            default_hint: None,
            scripted_label: None,
            scripted_hint: None,
            accounts_of: None,
            not_set_label: None,
            reset_model: HARNESS_DEFAULT_MODEL.to_owned(),
            wire: ModelWire::Bare,
        }
    }

    /// New task: Auto, the allowed instances, then Scripted.
    pub fn new_task() -> Self {
        Self {
            default_label: Some(AUTO_LABEL.to_owned()),
            default_hint: Some(AUTO_HINT.to_owned()),
            scripted_label: Some(SCRIPTED_TASK_LABEL.to_owned()),
            scripted_hint: Some(SCRIPTED_HINT.to_owned()),
            not_set_label: Some(NOT_SET_ROUTED.to_owned()),
            reset_model: String::new(),
            ..Self::chat()
        }
    }

    /// "Continue in new workstream": the run's own instance, the allowed
    /// instances, then Scripted.
    pub fn fork(same_label: String, session_adapter: Option<String>) -> Self {
        Self {
            default_label: Some(same_label),
            default_adapter: session_adapter.filter(|a| !a.is_empty()),
            scripted_label: Some(SCRIPTED_FORK_LABEL.to_owned()),
            scripted_hint: Some(SCRIPTED_HINT.to_owned()),
            wire: ModelWire::Qualified,
            ..Self::chat()
        }
    }

    /// A planning ticket's worker choice: the project default first, then the
    /// allowed instances. The scripted test double is not a worker choice.
    pub fn task_choice() -> Self {
        Self {
            default_label: Some(PROJECT_DEFAULT.to_owned()),
            default_hint: Some(TASK_CHOICE_HINT.to_owned()),
            scripted_label: None,
            scripted_hint: None,
            not_set_label: Some(NOT_SET_ROUTED.to_owned()),
            reset_model: String::new(),
            ..Self::chat()
        }
    }

    /// A workflow plugin step's harness: the project default first, then the
    /// allowed instances. Like a ticket's worker, the test double is not offered.
    pub fn node_choice() -> Self {
        Self {
            default_hint: Some(NODE_CHOICE_HINT.to_owned()),
            ..Self::task_choice()
        }
    }

    /// A project's account and model for one harness (the Harnesses tab).
    pub fn project_harness(adapter: &str) -> Self {
        Self {
            default_label: None,
            accounts_of: Some(adapter.to_owned()),
            not_set_label: Some(NOT_SET_PROJECT.to_owned()),
            reset_model: String::new(),
            ..Self::chat()
        }
    }
}

/// Everything a selection reads: the app-wide catalog state and the policy
/// of the project in scope.
#[derive(Clone, Copy)]
pub struct PickerContext<'a> {
    pub harnesses: &'a [Harness],
    pub runtimes: &'a [Runtime],
    pub policy: &'a HarnessPolicy,
    pub spec: &'a PickerSpec,
    /// Unix seconds, for the catalog's freshness line.
    pub now: i64,
}

impl PickerContext<'_> {
    pub fn options(&self) -> Vec<HarnessInstanceOption> {
        match &self.spec.accounts_of {
            Some(adapter) => harness_for(self.harnesses, adapter)
                .map(harness_accounts)
                .unwrap_or_default(),
            None => harness_instance_options(self.harnesses, self.policy),
        }
    }

    pub fn catalog(&self, adapter: &str) -> ModelCatalog {
        catalog_for_adapter(self.harnesses, self.runtimes, adapter)
    }
}

/// The request fields a selection sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestFields {
    pub adapter: Option<String>,
    /// The imported account; `None` with an adapter is the ambient config.
    pub profile_id: Option<String>,
    pub model: Option<String>,
}

impl RequestFields {
    /// Adds the chosen harness, model and account to a `task.create`
    /// payload; what is not chosen is left to routing.
    pub fn insert_into(self, payload: &mut serde_json::Map<String, serde_json::Value>) {
        if let Some(adapter) = self.adapter {
            payload.insert("adapter".into(), adapter.into());
        }
        if let Some(model) = self.model {
            payload.insert("model".into(), model.into());
        }
        if let Some(profile) = self.profile_id {
            payload.insert("profileId".into(), profile.into());
        }
    }
}

/// The model half of the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelPart {
    Select {
        labels: Vec<String>,
        values: Vec<String>,
        selected: Option<usize>,
        /// Only the harness default can apply (the server picks the harness).
        locked: bool,
    },
    /// No model applies; the sentence says why.
    Hint(String),
}

/// What the picker renders for a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerView {
    pub instance_labels: Vec<String>,
    /// The same rows for a tight row: no usage, and the account only where
    /// a harness is offered on several.
    pub instance_short_labels: Vec<String>,
    pub instance_choices: Vec<InstanceChoice>,
    pub instance_selected: Option<usize>,
    /// The chosen instance, short (no usage).
    pub instance_label: String,
    /// The harness whose catalog applies; empty when none does.
    pub adapter: String,
    pub model: ModelPart,
    /// The chosen model, short.
    pub model_label: String,
    pub notes: Vec<(NoteTone, String)>,
    /// Refresh / Retry, when a live catalog applies.
    pub refresh: Option<&'static str>,
    pub blocking: Option<String>,
    pub advisory: Option<String>,
}

impl PickerView {
    /// "Claude Code · work · opus", for a compact readout.
    pub fn summary(&self) -> String {
        format!("{} · {}", self.instance_label, self.model_label)
    }
}

/// An instance and a model, chosen together so a new harness never inherits
/// the previous harness's model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessSelection {
    pub choice: InstanceChoice,
    /// As chosen; normalised against the adapter where it is read.
    pub model: String,
    /// The model last picked per instance, restored when it is chosen again.
    remembered: BTreeMap<String, String>,
}

fn choice_key(choice: &InstanceChoice) -> String {
    match choice {
        InstanceChoice::Default => String::new(),
        InstanceChoice::Instance(key) => key.clone(),
        InstanceChoice::Scripted => SCRIPTED.to_owned(),
    }
}

impl HarnessSelection {
    pub fn new(choice: InstanceChoice, model: impl Into<String>) -> Self {
        Self {
            choice,
            model: model.into(),
            remembered: BTreeMap::new(),
        }
    }

    /// The project's default harness on its assigned account and saved model,
    /// when the project names one that is offered; else the surface default.
    pub fn project_default(ctx: &PickerContext) -> Self {
        let options = ctx.options();
        let preferred = ctx.policy.default_harness.as_deref().and_then(|adapter| {
            options
                .iter()
                .find(|o| o.adapter == adapter && o.project_account)
                .or_else(|| options.iter().find(|o| o.adapter == adapter))
        });
        match preferred {
            Some(option) => Self::new(
                InstanceChoice::Instance(option.key.clone()),
                ctx.policy
                    .model(&option.adapter)
                    .unwrap_or_else(|| ctx.spec.reset_model.clone()),
            ),
            None => Self::new(InstanceChoice::Default, String::new()),
        }
    }

    /// The instance and model a run or turn used. A run without a recorded
    /// account ran on the project's assigned one when there is one.
    pub fn from_run(
        ctx: &PickerContext,
        adapter: &str,
        profile_id: Option<&str>,
        model: &str,
    ) -> Self {
        let adapter = adapter.trim();
        if adapter.is_empty() {
            return Self::default();
        }
        if adapter == SCRIPTED {
            return Self::new(InstanceChoice::Scripted, String::new());
        }
        let profile = profile_id
            .filter(|p| !p.is_empty())
            .or_else(|| ctx.policy.account(adapter));
        Self::new(
            InstanceChoice::Instance(harness_instance_key(adapter, profile)),
            normalize_model(model, adapter).unwrap_or_default(),
        )
    }

    pub fn instance(&self, ctx: &PickerContext) -> Option<HarnessInstanceOption> {
        let InstanceChoice::Instance(key) = &self.choice else {
            return None;
        };
        ctx.options().into_iter().find(|o| &o.key == key)
    }

    /// The harness the model belongs to; empty when the server decides.
    pub fn adapter(&self, ctx: &PickerContext) -> String {
        match &self.choice {
            InstanceChoice::Default => ctx.spec.default_adapter.clone().unwrap_or_default(),
            InstanceChoice::Scripted => SCRIPTED.to_owned(),
            InstanceChoice::Instance(key) => self
                .instance(ctx)
                .map(|o| o.adapter)
                .unwrap_or_else(|| key.split(':').next().unwrap_or_default().to_owned()),
        }
    }

    /// Choosing another instance resets the model: the one last picked
    /// for it, else the project's saved model, else the surface's reset.
    pub fn choose(&mut self, choice: InstanceChoice, ctx: &PickerContext) {
        if choice == self.choice {
            return;
        }
        self.choice = choice;
        let adapter = self.adapter(ctx);
        self.model = match &self.choice {
            InstanceChoice::Scripted if ctx.spec.wire == ModelWire::Bare => String::new(),
            _ if adapter.is_empty() => String::new(),
            choice => self
                .remembered
                .get(&choice_key(choice))
                .cloned()
                .or_else(|| ctx.policy.model(&adapter))
                .unwrap_or_else(|| ctx.spec.reset_model.clone()),
        };
    }

    pub fn choose_model(&mut self, value: &str) {
        self.model = value.to_owned();
        self.remembered
            .insert(choice_key(&self.choice), value.to_owned());
    }

    fn takes_model(&self, adapter: &str) -> bool {
        !adapter.is_empty() && adapter != SCRIPTED
    }

    pub fn support(&self, ctx: &PickerContext) -> ModelSupport {
        let adapter = self.adapter(ctx);
        if !self.takes_model(&adapter) {
            return ModelSupport::Unset;
        }
        model_support(&adapter, &self.model, &ctx.catalog(&adapter))
    }

    /// A model the live list no longer reports: kept, and the send refused.
    pub fn blocking_error(&self, ctx: &PickerContext) -> Option<String> {
        match self.support(ctx) {
            ModelSupport::Unsupported(message) => Some(message),
            _ => None,
        }
    }

    /// A model that could not be verified because the list is unavailable.
    /// A warning only: a provider outage must not block a saved choice.
    pub fn advisory(&self, ctx: &PickerContext) -> Option<String> {
        match self.support(ctx) {
            ModelSupport::Unknown(message) => Some(message),
            _ => None,
        }
    }

    /// The fields to send, or the sentence that blocks the send.
    pub fn request(&self, ctx: &PickerContext) -> Result<RequestFields, String> {
        if let Some(message) = self.blocking_error(ctx) {
            return Err(message);
        }
        let adapter = self.adapter(ctx);
        let mut fields = RequestFields::default();
        match &self.choice {
            InstanceChoice::Default => {}
            InstanceChoice::Scripted => fields.adapter = Some(SCRIPTED.to_owned()),
            InstanceChoice::Instance(_) => {
                let option = self.instance(ctx).ok_or_else(|| {
                    "That account is no longer available. Choose another.".to_owned()
                })?;
                fields.adapter = Some(option.adapter);
                fields.profile_id = option.profile_id;
            }
        }
        if adapter.is_empty() || (adapter == SCRIPTED && ctx.spec.wire == ModelWire::Bare) {
            return Ok(fields);
        }
        fields.model = match (normalize_model(&self.model, &adapter), ctx.spec.wire) {
            (None, _) => None,
            (Some(model), ModelWire::Qualified) if model == HARNESS_DEFAULT_MODEL => {
                Some(format!("{adapter}/{HARNESS_DEFAULT_MODEL}"))
            }
            (Some(model), _) => Some(model),
        };
        Ok(fields)
    }

    /// A pinned choice (a ticket's worker, a workflow step's harness): `None`
    /// on the surface's default row, else the fields to store, which always
    /// name a harness.
    pub fn pinned(&self, ctx: &PickerContext) -> Result<Option<RequestFields>, String> {
        if self.choice == InstanceChoice::Default {
            return Ok(None);
        }
        let fields = self.request(ctx)?;
        if fields.adapter.as_deref().is_none_or(str::is_empty) {
            return Err("Choose a harness instance before saving this choice.".to_owned());
        }
        Ok(Some(fields))
    }

    pub fn view(&self, ctx: &PickerContext) -> PickerView {
        let spec = ctx.spec;
        let options = ctx.options();
        let mut labels = Vec::new();
        let mut short_labels = Vec::new();
        let mut choices = Vec::new();
        if let Some(label) = &spec.default_label {
            labels.push(label.clone());
            short_labels.push(label.clone());
            choices.push(InstanceChoice::Default);
        }
        short_labels.extend(short_instance_labels(&options));
        for option in &options {
            labels.push(option.label_with_usage());
            choices.push(InstanceChoice::Instance(option.key.clone()));
        }
        let adapter = self.adapter(ctx);
        // A chosen instance the fleet or the project no longer offers stays
        // visible as such, never swapped for another.
        let missing = match &self.choice {
            InstanceChoice::Instance(key) if !options.iter().any(|o| &o.key == key) => {
                let profile = key.split_once(':').map(|(_, p)| p);
                Some(format!(
                    "{} (unavailable)",
                    run_label(ctx.harnesses, &adapter, profile)
                ))
            }
            _ => None,
        };
        let scripted = match &spec.scripted_label {
            Some(label) => Some(label.as_str()),
            // A run on the test double still shows what it ran on.
            None if self.choice == InstanceChoice::Scripted => Some(SCRIPTED_FORK_LABEL),
            None => None,
        };
        let trailing = [
            missing.as_deref().map(|label| (label, self.choice.clone())),
            scripted.map(|label| (label, InstanceChoice::Scripted)),
        ];
        for (label, choice) in trailing.into_iter().flatten() {
            labels.push(label.to_owned());
            short_labels.push(label.to_owned());
            choices.push(choice);
        }
        let instance_selected = choices.iter().position(|c| *c == self.choice);
        let instance_label = match &self.choice {
            InstanceChoice::Instance(key) => options
                .iter()
                .find(|o| &o.key == key)
                .map(HarnessInstanceOption::label)
                .or(missing)
                .unwrap_or_default(),
            _ => instance_selected
                .and_then(|ix| labels.get(ix).cloned())
                .unwrap_or_default(),
        };

        let catalog = ctx.catalog(&adapter);
        let support = self.support(ctx);
        let (model, model_label, live) = if adapter.is_empty() {
            match &spec.default_hint {
                Some(hint) => (ModelPart::Hint(hint.clone()), String::new(), false),
                None => (
                    ModelPart::Select {
                        labels: vec!["Harness default".to_owned()],
                        values: vec![String::new()],
                        selected: Some(0),
                        locked: true,
                    },
                    "Harness default".to_owned(),
                    false,
                ),
            }
        } else if adapter == SCRIPTED {
            let hint = spec
                .scripted_hint
                .clone()
                .unwrap_or_else(|| SCRIPTED_HINT.to_owned());
            (ModelPart::Hint(hint), "deterministic".to_owned(), false)
        } else {
            let rows = model_options(
                &adapter,
                &catalog,
                &self.model,
                spec.not_set_label.as_deref(),
            );
            let value = normalize_model(&self.model, &adapter).unwrap_or_default();
            let label = match (value.is_empty(), &spec.not_set_label) {
                (true, Some(not_set)) => not_set.clone(),
                (true, None) => "Harness default".to_owned(),
                _ => model_short_label(&adapter, &value, &catalog),
            };
            (
                ModelPart::Select {
                    selected: rows.iter().position(|o| o.value == value),
                    labels: rows.iter().map(|o| o.label.clone()).collect(),
                    values: rows.into_iter().map(|o| o.value).collect(),
                    locked: false,
                },
                label,
                true,
            )
        };
        PickerView {
            instance_labels: labels,
            instance_short_labels: short_labels,
            instance_choices: choices,
            instance_selected,
            instance_label,
            notes: if live {
                status_notes(&adapter, &catalog, &support, ctx.now)
            } else {
                Vec::new()
            },
            refresh: live.then(|| refresh_label(&catalog)),
            blocking: match &support {
                ModelSupport::Unsupported(message) => Some(message.clone()),
                _ => None,
            },
            advisory: match &support {
                ModelSupport::Unknown(message) => Some(message.clone()),
                _ => None,
            },
            adapter: if live { adapter } else { String::new() },
            model,
            model_label,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::HarnessModel;
    use crate::harness::instances::tests::{account, claude, harness};
    use serde_json::json;

    fn with_models(mut h: Harness, ids: &[&str]) -> Harness {
        h.models = Some(ModelCatalog {
            status: "ok".into(),
            models: ids
                .iter()
                .map(|id| HarnessModel {
                    id: (*id).into(),
                    label: (*id).into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        h
    }

    fn fleet() -> Vec<Harness> {
        vec![
            with_models(claude(), &["opus", "sonnet"]),
            with_models(
                Harness {
                    profiles: vec![account("prof_codex", "team")],
                    ..harness("codex", "Codex", "codex")
                },
                &["gpt-5"],
            ),
        ]
    }

    fn policy(value: serde_json::Value) -> HarnessPolicy {
        HarnessPolicy::read(value.as_object().unwrap())
    }

    fn ctx<'a>(
        harnesses: &'a [Harness],
        policy: &'a HarnessPolicy,
        spec: &'a PickerSpec,
    ) -> PickerContext<'a> {
        PickerContext {
            harnesses,
            runtimes: &[],
            policy,
            spec,
            now: 0,
        }
    }

    #[test]
    fn the_chat_picker_lists_instances_not_harnesses() {
        let harnesses = fleet();
        let policy = HarnessPolicy::default();
        let spec = PickerSpec::chat();
        let ctx = ctx(&harnesses, &policy, &spec);
        let selection = HarnessSelection::default();
        let view = selection.view(&ctx);
        assert_eq!(
            view.instance_labels,
            [
                "Project default",
                "Claude Code · sjaak@kadima.tech — Claude Max",
                "Claude Code · home",
                "Codex · team",
            ]
        );
        assert_eq!(
            view.instance_short_labels,
            [
                "Project default",
                "Claude Code · sjaak@kadima.tech",
                "Claude Code · home",
                "Codex",
            ]
        );
        assert_eq!(view.instance_selected, Some(0));
        assert_eq!(view.summary(), "Project default · Harness default");
        assert!(matches!(view.model, ModelPart::Select { locked: true, .. }));
        assert_eq!(selection.request(&ctx).unwrap(), RequestFields::default());
    }

    #[test]
    fn choosing_an_instance_resets_the_model_and_sends_its_account() {
        let harnesses = fleet();
        let policy = policy(json!({ "harnessModels": { "codex": "gpt-5" } }));
        let spec = PickerSpec::chat();
        let ctx = ctx(&harnesses, &policy, &spec);
        let mut selection = HarnessSelection::default();
        selection.choose(InstanceChoice::Instance("claude:prof_work".into()), &ctx);
        assert_eq!(selection.model, HARNESS_DEFAULT_MODEL);
        selection.choose_model("opus");
        assert_eq!(
            selection.request(&ctx).unwrap(),
            RequestFields {
                adapter: Some("claude".into()),
                profile_id: Some("prof_work".into()),
                model: Some("opus".into()),
            }
        );
        let view = selection.view(&ctx);
        assert_eq!(view.summary(), "Claude Code · sjaak@kadima.tech · opus");
        assert_eq!(view.adapter, "claude");
        assert_eq!(view.refresh, Some("Refresh"));
        // The project's saved model applies to a newly chosen harness.
        selection.choose(InstanceChoice::Instance("codex:prof_codex".into()), &ctx);
        assert_eq!(selection.model, "gpt-5");
        assert_eq!(
            selection.request(&ctx).unwrap().profile_id.as_deref(),
            Some("prof_codex")
        );
        // And the model picked earlier comes back with its instance.
        selection.choose(InstanceChoice::Instance("claude:prof_work".into()), &ctx);
        assert_eq!(selection.model, "opus");
    }

    #[test]
    fn a_removed_model_is_kept_flagged_and_blocks() {
        let harnesses = fleet();
        let policy = HarnessPolicy::default();
        let spec = PickerSpec::chat();
        let ctx = ctx(&harnesses, &policy, &spec);
        let selection =
            HarnessSelection::new(InstanceChoice::Instance("claude:prof_work".into()), "haiku");
        let view = selection.view(&ctx);
        let ModelPart::Select {
            labels, selected, ..
        } = &view.model
        else {
            panic!("a model select")
        };
        assert_eq!(labels[*selected.as_ref().unwrap()], "haiku (unsupported)");
        assert!(view
            .blocking
            .as_deref()
            .unwrap()
            .contains("\"haiku\" is not currently reported"));
        assert!(selection.request(&ctx).is_err());
    }

    #[test]
    fn an_unavailable_list_warns_but_does_not_block() {
        let mut harnesses = fleet();
        harnesses[0].models = None;
        let policy = HarnessPolicy::default();
        let spec = PickerSpec::chat();
        let ctx = ctx(&harnesses, &policy, &spec);
        let selection =
            HarnessSelection::new(InstanceChoice::Instance("claude:prof_work".into()), "opus");
        assert!(selection
            .advisory(&ctx)
            .unwrap()
            .contains("could not be checked"));
        assert!(selection.request(&ctx).is_ok());
        assert_eq!(selection.view(&ctx).refresh, Some("Retry"));
    }

    #[test]
    fn a_turn_shows_the_instance_it_ran_on() {
        let harnesses = fleet();
        let policy = policy(json!({ "harnessAccounts": { "claude": "prof_home" } }));
        let spec = PickerSpec::chat();
        let ctx = ctx(&harnesses, &policy, &spec);
        let run = HarnessSelection::from_run(&ctx, "claude", None, "claude/sonnet");
        assert_eq!(
            run.choice,
            InstanceChoice::Instance("claude:prof_home".into())
        );
        assert_eq!(run.view(&ctx).summary(), "Claude Code · home · sonnet");
        let gone = HarnessSelection::from_run(&ctx, "claude", Some("prof_gone"), "");
        let view = gone.view(&ctx);
        assert_eq!(view.instance_label, "Claude Code (unavailable)");
        assert_eq!(
            view.instance_labels.last().unwrap(),
            "Claude Code (unavailable)"
        );
        let scripted = HarnessSelection::from_run(&ctx, "scripted", None, "x");
        assert_eq!(scripted.choice, InstanceChoice::Scripted);
        assert_eq!(scripted.view(&ctx).instance_label, SCRIPTED_FORK_LABEL);
    }

    #[test]
    fn new_task_starts_on_the_project_default_and_routes_otherwise() {
        let harnesses = fleet();
        let spec = PickerSpec::new_task();
        let pinned = policy(json!({
            "defaultHarness": "claude",
            "harnessAccounts": { "claude": "prof_home" },
            "harnessModels": { "claude": "sonnet" },
        }));
        let ctx_pinned = ctx(&harnesses, &pinned, &spec);
        let start = HarnessSelection::project_default(&ctx_pinned);
        assert_eq!(
            start.choice,
            InstanceChoice::Instance("claude:prof_home".into())
        );
        assert_eq!(start.model, "sonnet");
        assert_eq!(
            start.request(&ctx_pinned).unwrap(),
            RequestFields {
                adapter: Some("claude".into()),
                profile_id: Some("prof_home".into()),
                model: Some("sonnet".into()),
            }
        );

        let open = HarnessPolicy::default();
        let ctx_open = ctx(&harnesses, &open, &spec);
        let mut auto = HarnessSelection::project_default(&ctx_open);
        assert_eq!(auto.choice, InstanceChoice::Default);
        let view = auto.view(&ctx_open);
        assert_eq!(view.instance_labels.first().unwrap(), AUTO_LABEL);
        assert_eq!(view.instance_labels.last().unwrap(), SCRIPTED_TASK_LABEL);
        assert_eq!(view.model, ModelPart::Hint(AUTO_HINT.into()));
        assert_eq!(auto.request(&ctx_open).unwrap(), RequestFields::default());
        // A concrete harness without a saved model stays unset, so routing picks.
        auto.choose(
            InstanceChoice::Instance("codex:prof_codex".into()),
            &ctx_open,
        );
        assert_eq!(auto.model, "");
        assert_eq!(auto.view(&ctx_open).model_label, NOT_SET_ROUTED);
        assert_eq!(auto.request(&ctx_open).unwrap().model, None);
        auto.choose(InstanceChoice::Scripted, &ctx_open);
        assert_eq!(
            auto.request(&ctx_open).unwrap(),
            RequestFields {
                adapter: Some("scripted".into()),
                ..Default::default()
            }
        );
    }

    #[test]
    fn the_fork_qualifies_the_default_sentinel() {
        let harnesses = fleet();
        let policy = HarnessPolicy::default();
        let spec = PickerSpec::fork("Same as this run (claude)".into(), Some("claude".into()));
        let ctx = ctx(&harnesses, &policy, &spec);
        let mut selection = HarnessSelection::new(InstanceChoice::Default, "opus");
        assert_eq!(
            selection.request(&ctx).unwrap(),
            RequestFields {
                model: Some("opus".into()),
                ..Default::default()
            }
        );
        selection.choose(InstanceChoice::Instance("claude:prof_work".into()), &ctx);
        assert_eq!(
            selection.request(&ctx).unwrap().model.as_deref(),
            Some("claude/default")
        );
        selection.choose(InstanceChoice::Scripted, &ctx);
        assert_eq!(
            selection.request(&ctx).unwrap().model.as_deref(),
            Some("scripted/default")
        );
    }

    #[test]
    fn the_project_tab_offers_every_account_of_one_harness() {
        let harnesses = fleet();
        let policy = policy(json!({ "allowedHarnesses": ["codex"] }));
        let spec = PickerSpec::project_harness("claude");
        let ctx = ctx(&harnesses, &policy, &spec);
        let selection =
            HarnessSelection::new(InstanceChoice::Instance("claude:prof_work".into()), "");
        let view = selection.view(&ctx);
        assert_eq!(view.instance_labels.len(), 2);
        assert_eq!(view.model_label, NOT_SET_PROJECT);
        let ModelPart::Select { labels, .. } = &view.model else {
            panic!()
        };
        assert_eq!(labels[0], NOT_SET_PROJECT);
    }
}
