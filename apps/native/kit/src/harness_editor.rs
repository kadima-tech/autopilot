//! The harness editor: which harness instances (accounts) a project may use,
//! its default harness and, per assigned harness, its account and model in
//! the shared picker, saved with `project.update` as the web does. A removed
//! model is never substituted; Save stays disabled until the user picks a
//! supported one.

use crate::panel::{empty, panel};
use crate::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, Harness, Project};
use autopilot_shared::harness::instances::harness_accounts;
use autopilot_shared::harness::{
    accounts_unreported, CONTROL_PLANE_OUTDATED,
    harness_instance_key, ready_harnesses, HarnessInstanceOption, HarnessPolicy, HarnessSelection,
    InstanceChoice, PickerSpec,
};
use autopilot_shared::present::plural;
use autopilot_shared::projects::harness::{
    self, known_adapters, ready_adapters, save_payload, stale_accounts, unsupported_models,
    HarnessDraft,
};
use autopilot_ui::harness_picker;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Checkbox, Field, HarnessPicker, Select, Tag};
use autopilot_shared::api::ApiClient;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, EventEmitter, FontWeight, Render, SharedString, Window};

/// Every account of every ready harness: the tab's cards.
fn account_options(ready: &[&Harness]) -> Vec<HarnessInstanceOption> {
    ready.iter().flat_map(|h| harness_accounts(h)).collect()
}
use serde_json::{json, Map, Value};

/// The stand-in project id the tab uses while it edits the global defaults.
const DEFAULTS_ID: &str = "__harness_defaults__";

/// The editor's unsaved draft and save state.
#[derive(Default)]
struct HarnessEdit {
    project_id: String,
    draft: Option<HarnessDraft>,
    status: crate::WriteStatus,
    /// Editing the global defaults instead of the project.
    global: bool,
    /// The global harness defaults, once read.
    defaults: Option<Map<String, Value>>,
    defaults_error: Option<String>,
}

/// One harness editor: for a project (with "This project / All projects"), or
/// for the defaults alone (Preferences → Harness defaults). The same controls
/// edit both; a project saves only what differs from the defaults.
pub struct HarnessEditor {
    client: ApiClient,
    harnesses: Vec<Harness>,
    /// `None` edits the defaults only.
    project: Option<Project>,
    edit: HarnessEdit,
}

impl EventEmitter<ScreenEvent> for HarnessEditor {}

impl HarnessEditor {
    pub fn for_project(client: ApiClient, harnesses: Vec<Harness>, project: Project) -> Self {
        Self { client, harnesses, project: Some(project), edit: HarnessEdit::default() }
    }

    pub fn for_defaults(client: ApiClient, harnesses: Vec<Harness>) -> Self {
        Self {
            client,
            harnesses,
            project: None,
            edit: HarnessEdit { global: true, ..Default::default() },
        }
    }

    pub fn set_harnesses(&mut self, harnesses: Vec<Harness>, cx: &mut Context<Self>) {
        self.harnesses = harnesses;
        cx.notify();
    }

    /// The project after a refresh; a different project starts a fresh draft.
    pub fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        if self.project.as_ref().map(|current| current.id.as_str()) != Some(project.id.as_str()) {
            self.edit = HarnessEdit { defaults: self.edit.defaults.take(), ..Default::default() };
        }
        self.project = Some(project);
        cx.notify();
    }

    /// Instances assigned in the draft, for the project tab's count.
    pub fn assigned_count(&self) -> usize {
        match &self.project {
            Some(project) => self.harness_assigned(&self.harness_scope(project)),
            None => self.harness_assigned(&self.defaults_project()),
        }
    }

    fn ready(&self) -> Vec<&Harness> {
        ready_harnesses(&self.harnesses)
    }

    /// Every harness the control plane lists, which an unset policy allows.
    fn known(&self) -> Vec<String> {
        known_adapters(&self.harnesses)
    }

    /// A project compares its draft with the global defaults, so it cannot
    /// save before they are read: against an empty stand-in, an override
    /// could be dropped and a disabled harness enabled.
    fn can_save(&self, project: &Project) -> bool {
        project.id == DEFAULTS_ID || self.edit.defaults.is_some()
    }

    /// The global defaults as a project, so every control edits them unchanged.
    fn defaults_project(&self) -> Project {
        let defaults = self.edit.defaults.clone().unwrap_or_default();
        Project {
            id: DEFAULTS_ID.to_owned(),
            name: "All projects".to_owned(),
            effective_configuration: Some(defaults.clone()),
            configuration: defaults,
            ..Default::default()
        }
    }

    /// What the tab edits: the project, or the defaults in the global scope.
    fn harness_scope(&self, project: &Project) -> Project {
        if self.edit.global {
            self.defaults_project()
        } else {
            project.clone()
        }
    }

    /// Read the global defaults once; the project scope compares against them.
    fn load_harness_defaults(&mut self, cx: &mut Context<Self>) {
        if self.edit.defaults.is_some() {
            return;
        }
        screen::fetch(
            &self.client,
            cx,
            |client| client.harness_defaults(),
            |this, result, cx| {
                match result {
                    Ok(defaults) => {
                        this.edit.defaults = Some(defaults);
                        this.edit.defaults_error = None;
                    }
                    Err(error) => this.edit.defaults_error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    fn set_harness_scope(&mut self, global: bool, cx: &mut Context<Self>) {
        if self.edit.global != global {
            self.edit.global = global;
            self.edit.draft = None;
            self.edit.status = Default::default();
        }
        cx.notify();
    }

    /// The draft being edited for `project`, or one read from its effective policy.
    fn harness_draft(&self, project: &Project) -> HarnessDraft {
        match &self.edit.draft {
            Some(draft) if self.edit.project_id == project.id => draft.clone(),
            _ => HarnessDraft::initial(&project.harness_policy(), &self.known()),
        }
    }

    /// The tab's count: instances assigned in the draft.
    fn harness_assigned(&self, project: &Project) -> usize {
        let draft = self.harness_draft(project);
        let ready = self.ready();
        let options = account_options(&ready);
        options
            .iter()
            .filter(|option| draft.selected(option, &options))
            .count()
    }

    fn edit_harness(
        &mut self,
        project_id: &str,
        edit: impl FnOnce(&mut HarnessDraft, &[&Harness]),
        cx: &mut Context<Self>,
    ) {
        let project = if project_id == DEFAULTS_ID {
            self.defaults_project()
        } else {
            let Some(project) = self.project.clone().filter(|project| project.id == project_id) else {
                return;
            };
            project
        };
        let mut draft = self.harness_draft(&project);
        let ready = ready_harnesses(&self.harnesses);
        edit(&mut draft, &ready);
        if self.edit.project_id != project.id {
            self.edit.status = Default::default();
        }
        self.edit.project_id = project.id.clone();
        self.edit.draft = Some(draft);
        self.edit.status.note = None;
        cx.notify();
    }

    fn save_harnesses(&mut self, project_id: String, cx: &mut Context<Self>) {
        let global = project_id == DEFAULTS_ID;
        let project = if global {
            self.defaults_project()
        } else {
            let Some(project) = self.project.clone().filter(|project| project.id == project_id) else {
                return;
            };
            project
        };
        if !self.can_save(&project) {
            return;
        }
        let draft = self.harness_draft(&project);
        let ready = self.ready();
        let known = self.known();
        let (command, payload, saved) = if global {
            // The defaults store what differs from the built-in values, so an
            // unset harness list keeps meaning "every harness".
            let (configuration, saved) = harness::save_overrides(
                &project.configuration,
                &HarnessPolicy::default(),
                &draft,
                &ready,
                &known,
            );
            let defaults: Map<String, Value> = harness::OVERRIDABLE_KEYS
                .iter()
                .filter_map(|key| configuration.get(*key).filter(|value| !value.is_null()).map(|value| ((*key).to_owned(), value.clone())))
                .collect();
            ("app.settings.update", json!({ "harnessDefaults": defaults }), saved)
        } else {
            // A project stores only what differs from the defaults.
            let inherited = HarnessPolicy::read(&self.edit.defaults.clone().unwrap_or_default());
            let (configuration, saved) =
                harness::save_overrides(&project.configuration, &inherited, &draft, &ready, &known);
            ("project.update", save_payload(&project.id, configuration), saved)
        };
        self.edit.project_id = project.id.clone();
        self.edit.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    command,
                    payload,
                    "Could not save the harness assignment.",
                ))
            },
            move |this, result, cx| {
                this.edit.status.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        if this.edit.project_id == project_id {
                            this.edit.draft = Some(saved);
                        }
                        if global {
                            // Every project's inherited values change; read them again.
                            this.edit.defaults = None;
                            this.load_harness_defaults(cx);
                        }
                        this.edit.status.note = Some(
                            if global {
                                "Defaults saved. Projects that do not override a setting use them."
                            } else {
                                "Harness, account and model assignment saved."
                            }
                            .to_owned(),
                        );
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Ok(Err(error)) => this.edit.status.error = Some(error),
                    Err(error) => this.edit.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /// "This project / All projects" and, for a project, what it overrides.
    fn harness_scope_bar(&mut self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let global = self.edit.global;
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                Button::new("harness-scope-project", format!("This project · {}", project.name))
                    .when(!global, |button| button.primary())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_harness_scope(false, cx))),
            )
            .child(
                Button::new("harness-scope-global", "All projects (defaults)")
                    .when(global, |button| button.primary())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_harness_scope(true, cx))),
            );
        if let Some(error) = self.edit.defaults_error.clone() {
            return div().flex().flex_col().gap(px(6.)).child(bar).child(Banner::error(error)).into_any_element();
        }
        if global {
            bar = bar.child(hint_text("Every project uses these unless it overrides a setting."));
            return bar.into_any_element();
        }
        let adapters = self.known();
        let inherited = HarnessPolicy::read(&self.edit.defaults.clone().unwrap_or_default());
        let draft = self.harness_draft(project);
        let overridden = harness::overridden_keys(&draft, &inherited, &adapters);
        if overridden.is_empty() {
            bar = bar.child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child("Inherits every setting from the defaults."),
            );
            return bar.into_any_element();
        }
        bar = bar.child(
            div()
                .text_size(text::small())
                .text_color(color(base.dim))
                .child("Overridden here:"),
        );
        for key in overridden {
            let pid = project.id.clone();
            let inherited = inherited.clone();
            let adapters = adapters.clone();
            bar = bar
                .child(Tag::new(harness::setting_label(key)))
                .child(
                    Button::new(SharedString::from(format!("harness-reset-{key}")), "Reset")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let (inherited, adapters) = (inherited.clone(), adapters.clone());
                            this.edit_harness(&pid, move |d, _| harness::reset_key(d, key, &inherited, &adapters), cx)
                        })),
                );
        }
        bar.into_any_element()
    }

    /// The harness controls for a project, or for the defaults (a stand-in project).
    fn harness_editor(
        &mut self,
        project: &Project,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let catalog = harness_picker::catalog(cx);
        let ready = self.ready();
        let adapters = ready_adapters(&ready);
        let known = self.known();
        let policy = project.harness_policy();
        let can_save = self.can_save(project);
        let draft = self.harness_draft(project);
        let options = account_options(&ready);
        let selected_count = options.iter().filter(|o| draft.selected(o, &options)).count();
        let status = if self.edit.project_id == project.id {
            self.edit.status.clone()
        } else {
            Default::default()
        };
        let busy = status.busy;
        let pid = project.id.clone();

        let mut trailing = Vec::new();
        if !ready.is_empty() {
            let (all, clear, list) = (pid.clone(), pid.clone(), adapters.clone());
            trailing.push(
                Button::new("harness-enable-all", "Enable all harnesses")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let list = list.clone();
                        this.edit_harness(&all, |d, _| d.enable_all(&list), cx)
                    }))
                    .into_any_element(),
            );
            trailing.push(
                Button::new("harness-clear", "Clear")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.edit_harness(&clear, |d, _| d.clear(), cx)
                    }))
                    .into_any_element(),
            );
        }
        let mut section = panel(
            "Accounts available to this project",
            Some(selected_count),
            trailing,
        );

        if ready.is_empty() {
            section = section.child(empty(if accounts_unreported(&self.harnesses) {
                CONTROL_PLANE_OUTDATED
            } else {
                "No harness has an account set up. Add one in Settings → Accounts; a harness needs an account before a project can run on it."
            }));
        } else {
            let cards = options.iter().enumerate().map(|(ix, option)| {
                let selected = draft.selected(option, &options);
                let is_default =
                    selected && draft.configured_default() == Some(option.adapter.as_str());
                let (project_id, key) = (pid.clone(), option.key.clone());
                div()
                    .w(px(230.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(9.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(color(if is_default {
                        base.accent_dim
                    } else {
                        base.line_soft
                    }))
                    .bg(color(base.panel_2))
                    .when(!selected, |el| el.opacity(0.62))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(text::control())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                Checkbox::new(("harness-instance", ix), option.account.clone())
                                    .checked(selected)
                                    .disabled(busy)
                                    .on_toggle(cx.listener(move |this, on: &bool, _, cx| {
                                        let (on, key) = (*on, key.clone());
                                        this.edit_harness(
                                            &project_id,
                                            move |d, ready| {
                                                let options = account_options(ready);
                                                if let Some(o) =
                                                    options.iter().find(|o| o.key == key)
                                                {
                                                    d.toggle(o, on, &options);
                                                }
                                            },
                                            cx,
                                        )
                                    })),
                            )
                            .when(is_default, |el| el.child(Tag::new("default"))),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(color(base.dim))
                            .child(option.harness_line()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10.))
                            .text_color(color(base.faint))
                            .child(option.identity().to_owned()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10.))
                            .text_color(color(base.faint))
                            .child(option.plan()),
                    )
            });
            section = section.child(div().flex().flex_wrap().gap(px(8.)).children(cards));
        }

        let stale = stale_accounts(&draft, &ready);
        if !stale.is_empty() {
            section = section.child(Banner::neutral(format!(
                "An assigned account is no longer detected for {}. Choose an instance or save to clear the assignment.",
                stale.join(", ")
            )));
        }

        let allowed: Vec<&Harness> = ready
            .iter()
            .copied()
            .filter(|h| draft.allows(h.adapter.as_deref().unwrap_or("")))
            .collect();
        let default_options: Vec<String> =
            std::iter::once("Auto — first allowed harness".to_owned())
                .chain(allowed.iter().map(|h| h.name.clone()))
                .collect();
        let default_ix = draft
            .configured_default()
            .and_then(|d| allowed.iter().position(|h| h.adapter.as_deref() == Some(d)))
            .map_or(0, |ix| ix + 1);
        let default_adapters: Vec<String> = allowed
            .iter()
            .map(|h| h.adapter.clone().unwrap_or_default())
            .collect();
        let default_pid = pid.clone();
        let billing_pid = pid.clone();
        let mut policy_box = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(9.))
            .border_t_1()
            .border_color(color(base.line_soft))
            .child(
                Field::new(
                    "Project default harness",
                    Select::new("project-default-harness")
                        .options(default_options)
                        .selected(Some(default_ix))
                        .disabled(busy || ready.is_empty())
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            let value = ix
                                .checked_sub(1)
                                .and_then(|ix| default_adapters.get(ix).cloned())
                                .unwrap_or_default();
                            this.edit_harness(&default_pid, move |d, _| d.default_harness = value, cx)
                        })),
                )
                .hint("New tasks start here when the project is auto-routed; on the account selected for that harness above. A task can still be started on another account."),
            )
            .child(
                Field::new(
                    "How runs pay",
                    Select::new("project-billing-mode")
                        .options(vec![
                            "API credits (default)".to_owned(),
                            "Subscription usage".to_owned(),
                        ])
                        .selected(Some(if draft.billing_mode == "subscription" { 1 } else { 0 }))
                        .disabled(busy)
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            let value = if *ix == 1 { "subscription" } else { "" };
                            this.edit_harness(
                                &billing_pid,
                                move |d, _| d.billing_mode = value.to_owned(),
                                cx,
                            )
                        })),
                )
                .hint("Stated on every run before it spends. “Subscription usage” runs Codex and Grok on the account connected in Settings; other harnesses use the credential stored with their account. It is labelled unverified until a live billing test is recorded, and a failed refresh never switches to API credits."),
            );

        if !allowed.is_empty() {
            policy_box = policy_box
                .child(
                    div()
                        .text_size(text::control())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(base.dim))
                        .child("Model for each assigned harness"),
                )
                .child(hint_text("The live set comes from the harness itself. “Harness default” is an explicit choice; a model left not set is not a saved choice, and routing resolves the harness default when work starts."));
            for h in allowed.iter() {
                let Some(catalog) = catalog.clone() else {
                    break;
                };
                let adapter = h.adapter.clone().unwrap_or_default();
                let spec = PickerSpec::project_harness(&adapter);
                let selection = HarnessSelection::new(
                    InstanceChoice::Instance(harness_instance_key(
                        &adapter,
                        draft.accounts.get(&adapter).map(String::as_str),
                    )),
                    draft.model(&adapter),
                );
                let view = {
                    let state = catalog.read(cx);
                    selection.view(&state.context(&policy, &spec))
                };
                let (account_pid, model_pid) = (pid.clone(), pid.clone());
                let (account_adapter, model_adapter) = (adapter.clone(), adapter.clone());
                let picker = HarnessPicker::new(format!("project-harness-{adapter}"), view)
                    .labels(format!("{} account", h.name), format!("{} model", h.name))
                    .catalog(&catalog, cx)
                    .disabled(busy)
                    .on_instance({
                        let entity = cx.entity().downgrade();
                        move |choice, _, cx| {
                            let InstanceChoice::Instance(key) = choice else {
                                return;
                            };
                            let (pid, adapter) = (account_pid.clone(), account_adapter.clone());
                            let _ = entity.update(cx, |this, cx| {
                                this.edit_harness(
                                    &pid,
                                    move |d, ready| {
                                        let accounts = ready
                                            .iter()
                                            .filter(|h| {
                                                h.adapter.as_deref() == Some(adapter.as_str())
                                            })
                                            .flat_map(|h| harness_accounts(h))
                                            .collect::<Vec<_>>();
                                        if let Some(o) = accounts.iter().find(|o| o.key == key) {
                                            d.toggle(o, true, &accounts);
                                        }
                                    },
                                    cx,
                                )
                            });
                        }
                    })
                    .on_model({
                        let entity = cx.entity().downgrade();
                        move |value, _, cx| {
                            let (pid, adapter) = (model_pid.clone(), model_adapter.clone());
                            let _ = entity.update(cx, |this, cx| {
                                this.edit_harness(
                                    &pid,
                                    move |d, _| d.set_model(&adapter, &value),
                                    cx,
                                )
                            });
                        }
                    });
                policy_box = policy_box.child(picker);
            }
        }

        let auto_pid = pid.clone();
        policy_box = policy_box.child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .pt(px(9.))
                .border_t_1()
                .border_color(color(base.line_soft))
                .child(
                    Checkbox::new("project-auto-route", "Choose the model automatically")
                        .checked(draft.auto_route_models)
                        .disabled(busy)
                        .on_toggle(cx.listener(move |this, checked: &bool, _, cx| {
                            let (pid, checked) = (auto_pid.clone(), *checked);
                            this.edit_harness(&pid, move |d, _| d.auto_route_models = checked, cx)
                        })),
                )
                .child(hint_text(
                    "When a task has no model chosen, Jev picks one from the active harness's live list. Off keeps every saved model choice and uses the harness default where none is set.",
                )),
        );
        let fallback_pid = pid.clone();
        policy_box = policy_box.child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .pt(px(9.))
                .border_t_1()
                .border_color(color(base.line_soft))
                .child(
                    Checkbox::new("project-harness-fallback", "Fall back to another harness")
                        .checked(draft.harness_fallback)
                        .disabled(busy)
                        .on_toggle(cx.listener(move |this, checked: &bool, _, cx| {
                            let (pid, checked) = (fallback_pid.clone(), *checked);
                            this.edit_harness(&pid, move |d, _| d.harness_fallback = checked, cx)
                        })),
                )
                .child(hint_text(
                    "When the harness chosen for work is not assigned to this project or has no online runtime, run on another allowed harness and say why. Off fails the work with the reason. A harness you choose for a ticket is used whenever it is available.",
                )),
        );
        let approve_pid = pid.clone();
        policy_box = policy_box.child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .pt(px(9.))
                .border_t_1()
                .border_color(color(base.line_soft))
                .child(
                    Checkbox::new("project-auto-approve", "Auto-approve tool calls")
                        .checked(draft.auto_approve_tools)
                        .disabled(busy)
                        .on_toggle(cx.listener(move |this, checked: &bool, _, cx| {
                            let (pid, checked) = (approve_pid.clone(), *checked);
                            this.edit_harness(&pid, move |d, _| d.auto_approve_tools = checked, cx)
                        })),
                )
                .child(hint_text(
                    "Agents run every shell command and tool without asking you first, and calls already waiting are approved on save. Off asks before anything outside the read-only checks and your \"Always allow\" rules.",
                )),
        );
        policy_box = policy_box.children(status.banners());
        let unsupported = match &catalog {
            Some(catalog) => {
                let state = catalog.read(cx);
                unsupported_models(&draft, &ready, state.harnesses(), state.runtimes())
            }
            None => Vec::new(),
        };
        if !unsupported.is_empty() {
            policy_box = policy_box.child(Banner::error(format!(
                "A saved model is no longer reported by {}. Choose a supported model above before saving; no model is substituted automatically.",
                unsupported.join(", ")
            )));
        }
        let dirty = draft.dirty(&policy, &known);
        let save_pid = pid.clone();
        policy_box = policy_box.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().child(hint_text(format!(
                    "{selected_count} of {} account{} assigned to this project.",
                    options.len(),
                    plural(options.len())
                ))))
                .child(
                    Button::new("project-harness-save", "Save harness assignment")
                        .primary()
                        .pending(busy)
                        .pending_label("Saving…")
                        .disabled(!dirty || !can_save || !unsupported.is_empty())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.save_harnesses(save_pid.clone(), cx)
                        })),
                ),
        );
        section = section.child(policy_box);
        section.into_any_element()
    }
}

impl Render for HarnessEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.edit.defaults.is_none() && self.edit.defaults_error.is_none() {
            self.load_harness_defaults(cx);
        }
        let Some(project) = self.project.clone() else {
            let defaults = self.defaults_project();
            return self.harness_editor(&defaults, window, cx);
        };
        let scope_bar = self.harness_scope_bar(&project, cx);
        let scoped = self.harness_scope(&project);
        let body = self.harness_editor(&scoped, window, cx);
        div().flex().flex_col().gap(px(12.)).child(scope_bar).child(body).into_any_element()
    }
}
