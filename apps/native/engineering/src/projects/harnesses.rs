//! The Harnesses tab: which harness instances (accounts) a project may use,
//! its default harness and, per assigned harness, its account and model in
//! the shared picker, saved with `project.update` as the web does. A removed
//! model is never substituted; Save stays disabled until the user picks a
//! supported one.

use super::{columns, empty, panel, prose, ProjectsScreen};
use crate::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, Harness, Project};
use autopilot_shared::harness::instances::harness_accounts;
use autopilot_shared::harness::{
    harness_instance_key, ready_harnesses, HarnessInstanceOption, HarnessPolicy, HarnessSelection,
    InstanceChoice, PickerSpec,
};
use autopilot_shared::present::plural;
use autopilot_shared::projects::harness::{
    self, ready_adapters, save_payload, stale_accounts, unsupported_models, HarnessDraft,
};
use autopilot_ui::harness_picker;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Checkbox, Field, HarnessPicker, Select, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString, Window};

/// Every account of every ready harness: the tab's cards.
fn account_options(ready: &[&Harness]) -> Vec<HarnessInstanceOption> {
    ready.iter().flat_map(|h| harness_accounts(h)).collect()
}
use serde_json::{json, Map, Value};

/// The stand-in project id the tab uses while it edits the global defaults.
const DEFAULTS_ID: &str = "__harness_defaults__";

/// The harness settings in effect: resolved against the defaults when the API sent them.
fn effective(project: &Project) -> &Map<String, Value> {
    project.effective_configuration.as_ref().unwrap_or(&project.configuration)
}

impl ProjectsScreen {
    fn ready(&self) -> Vec<&Harness> {
        ready_harnesses(&self.harnesses)
    }

    /// The global defaults as a project, so every control edits them unchanged.
    fn defaults_project(&self) -> Project {
        let defaults = self.harness.defaults.clone().unwrap_or_default();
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
        if self.harness.global {
            self.defaults_project()
        } else {
            project.clone()
        }
    }

    /// Read the global defaults once; the project scope compares against them.
    pub(super) fn load_harness_defaults(&mut self, cx: &mut Context<Self>) {
        if self.harness.defaults.is_some() {
            return;
        }
        screen::fetch(
            &self.client,
            cx,
            |client| client.harness_defaults(),
            |this, result, cx| {
                match result {
                    Ok(defaults) => {
                        this.harness.defaults = Some(defaults);
                        this.harness.defaults_error = None;
                    }
                    Err(error) => this.harness.defaults_error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    fn set_harness_scope(&mut self, global: bool, cx: &mut Context<Self>) {
        if self.harness.global != global {
            self.harness.global = global;
            self.harness.draft = None;
            self.harness.status = Default::default();
        }
        cx.notify();
    }

    /// The draft being edited for `project`, or one read from its effective policy.
    fn harness_draft(&self, project: &Project) -> HarnessDraft {
        match &self.harness.draft {
            Some(draft) if self.harness.project_id == project.id => draft.clone(),
            _ => HarnessDraft::initial(
                &HarnessPolicy::read(effective(project)),
                &ready_adapters(&self.ready()),
            ),
        }
    }

    /// The tab's count: instances assigned in the draft.
    pub(super) fn harness_assigned(&self, project: &Project) -> usize {
        let draft = self.harness_draft(project);
        let ready = self.ready();
        account_options(&ready)
            .iter()
            .filter(|option| draft.selected(option))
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
            let Some(project) = self.project(project_id).cloned() else {
                return;
            };
            project
        };
        let mut draft = self.harness_draft(&project);
        let ready = ready_harnesses(&self.harnesses);
        edit(&mut draft, &ready);
        if self.harness.project_id != project.id {
            self.harness.status = Default::default();
        }
        self.harness.project_id = project.id.clone();
        self.harness.draft = Some(draft);
        self.harness.status.note = None;
        cx.notify();
    }

    fn save_harnesses(&mut self, project_id: String, cx: &mut Context<Self>) {
        let global = project_id == DEFAULTS_ID;
        let project = if global {
            self.defaults_project()
        } else {
            let Some(project) = self.project(&project_id).cloned() else {
                return;
            };
            project
        };
        let draft = self.harness_draft(&project);
        let ready = self.ready();
        let policy = HarnessPolicy::read(effective(&project));
        let (command, payload, saved) = if global {
            // The defaults are a complete setup: every setting is stored.
            let (configuration, saved) = harness::save(&project.configuration, &policy, &draft, &ready);
            let defaults: Map<String, Value> = harness::OVERRIDABLE_KEYS
                .iter()
                .filter_map(|key| configuration.get(*key).filter(|value| !value.is_null()).map(|value| ((*key).to_owned(), value.clone())))
                .collect();
            ("app.settings.update", json!({ "harnessDefaults": defaults }), saved)
        } else {
            // A project stores only what differs from the defaults.
            let inherited = HarnessPolicy::read(&self.harness.defaults.clone().unwrap_or_default());
            let (configuration, saved) =
                harness::save_overrides(&project.configuration, &policy, &inherited, &draft, &ready);
            ("project.update", save_payload(&project.id, configuration), saved)
        };
        self.harness.project_id = project.id.clone();
        self.harness.status.start();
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
                this.harness.status.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        if this.harness.project_id == project_id {
                            this.harness.draft = Some(saved);
                        }
                        if global {
                            // Every project's inherited values change; read them again.
                            this.harness.defaults = None;
                            this.load_harness_defaults(cx);
                        }
                        this.harness.status.note = Some(
                            if global {
                                "Defaults saved. Projects that do not override a setting use them."
                            } else {
                                "Harness, account and model assignment saved."
                            }
                            .to_owned(),
                        );
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Ok(Err(error)) => this.harness.status.error = Some(error),
                    Err(error) => this.harness.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /// Save or revoke the project's Jev key. The field is write-only and is
    /// cleared after a successful save; the response never contains the key.
    fn save_routing_key(&mut self, project_id: String, clear: bool, cx: &mut Context<Self>) {
        let key = if clear {
            String::new()
        } else {
            self.routing_key.read(cx).text().trim().to_owned()
        };
        if !clear && key.is_empty() {
            self.routing_status.error = Some("Enter a Jev API key first.".to_owned());
            cx.notify();
            return;
        }
        self.routing_status.start();
        let payload = json!({
            "projectId": project_id,
            "jevApiKey": if clear { Value::Null } else { Value::String(key) },
        });
        let done = if clear {
            "Jev key removed; routing falls back safely."
        } else {
            "Jev key saved for this project."
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.routing.save",
                    payload,
                    "Could not save the Jev key.",
                ))
            },
            move |this, result, cx| {
                this.routing_status.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        this.routing_status.note = Some(done.to_owned());
                        this.routing_key.update(cx, |input, cx| input.clear(cx));
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Ok(Err(error)) => this.routing_status.error = Some(error),
                    Err(error) => this.routing_status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    pub(super) fn harnesses_tab(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.harness.defaults.is_none() && self.harness.defaults_error.is_none() {
            self.load_harness_defaults(cx);
        }
        let scope_bar = self.harness_scope_bar(project, cx);
        let scoped = self.harness_scope(project);
        let body = self.harness_editor(&scoped, window, cx);
        div().flex().flex_col().gap(px(12.)).child(scope_bar).child(body).into_any_element()
    }

    /// "This project / All projects" and, for a project, what it overrides.
    fn harness_scope_bar(&mut self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let global = self.harness.global;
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
        if let Some(error) = self.harness.defaults_error.clone() {
            return div().flex().flex_col().gap(px(6.)).child(bar).child(Banner::error(error)).into_any_element();
        }
        if global {
            bar = bar.child(hint_text("Every project uses these unless it overrides a setting."));
            return bar.into_any_element();
        }
        let ready = self.ready();
        let adapters = ready_adapters(&ready);
        let inherited = HarnessPolicy::read(&self.harness.defaults.clone().unwrap_or_default());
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
        let policy = HarnessPolicy::read(effective(project));
        let draft = self.harness_draft(project);
        let options = account_options(&ready);
        let selected_count = options.iter().filter(|o| draft.selected(o)).count();
        let status = if self.harness.project_id == project.id {
            self.harness.status.clone()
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
            "Harness instances available to this project",
            Some(selected_count),
            trailing,
        );

        if ready.is_empty() {
            section = section.child(empty("No harness is detected and ready on this machine. Install or sign in to one from the harness panel; project-level assignment will appear here."));
        } else {
            let cards = options.iter().enumerate().map(|(ix, option)| {
                let selected = draft.selected(option);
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
                                                if let Some(o) = account_options(ready)
                                                    .iter()
                                                    .find(|o| o.key == key)
                                                {
                                                    d.toggle(o, on);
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
                .hint("New tasks start here when the project is auto-routed; the selected instance for that harness supplies its account. A worker can still pick another for one task."),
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
                .hint("Stated on every run before it spends. “Subscription usage” runs Codex and Grok on the account connected in Settings; other harnesses keep their own sign-in. It is labelled unverified until a live billing test is recorded, and a failed refresh never switches to API credits."),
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
                                            d.toggle(o, true);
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
        let dirty = draft.dirty(&policy, &adapters);
        let save_pid = pid.clone();
        policy_box = policy_box.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().child(hint_text(format!(
                    "{selected_count} of {} detected instance{} assigned to this project.",
                    options.len(),
                    plural(options.len())
                ))))
                .child(
                    Button::new("project-harness-save", "Save harness assignment")
                        .primary()
                        .pending(busy)
                        .pending_label("Saving…")
                        .disabled(!dirty || !unsupported.is_empty())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.save_harnesses(save_pid.clone(), cx)
                        })),
                ),
        );
        section = section.child(policy_box);

        let routing = project.routing.as_ref();
        let configured = routing.map(|r| r.jev.configured).unwrap_or(false);
        let source = routing
            .and_then(|r| r.jev.source.clone())
            .filter(|source| !source.is_empty())
            .unwrap_or_else(|| "not configured".to_owned());
        let model = routing.map(|r| r.jev.model.clone()).unwrap_or_default();
        let endpoint = routing.map(|r| r.jev.endpoint.clone()).unwrap_or_default();
        let timeout = routing.map(|r| r.jev.timeout_ms).unwrap_or(0);
        let routing_line = if configured {
            format!("Configured from {source}. Model {model}; falls back after {timeout} ms.")
        } else {
            "Not configured. Tasks still start on the harness default, and the fallback is recorded."
                .to_owned()
        };
        let save_key_pid = pid.clone();
        let remove_key_pid = pid.clone();
        let key_busy = busy || self.routing_status.busy;
        let routing_panel = panel("Automatic model routing", None, Vec::new())
            .child(prose(
                "An explicit model, or one saved above for the harness, always wins. Otherwise Jev chooses from the active harness's live model list. If Jev is missing, slow or returns something the harness cannot run, the task starts on the harness default and the fallback is visible in its history.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(Tag::new(if configured { "configured" } else { "not configured" }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(color(base.dim))
                            .child(routing_line),
                    ),
            )
            .child(Field::new("Jev API key", self.routing_key.clone()))
            .child(hint_text(
                "Stored in this project's credential store; never shown in prompts, logs or errors. Remove it to revoke routing.",
            ))
            .when(!endpoint.is_empty(), |el| {
                el.child(hint_text(format!(
                    "Endpoint: {endpoint} · model {model} · timeout {timeout} ms"
                )))
            })
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new("jev-key-save", "Save key")
                            .primary()
                            .disabled(key_busy)
                            .pending(self.routing_status.busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.save_routing_key(save_key_pid.clone(), false, cx)
                            })),
                    )
                    .child(
                        Button::new("jev-key-remove", "Remove key")
                            .disabled(!configured || key_busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.save_routing_key(remove_key_pid.clone(), true, cx)
                            })),
                    ),
            )
            .children(self.routing_status.banners());

        if project.id == DEFAULTS_ID {
            // The Jev key and routing are per project; the defaults have neither.
            return section.into_any_element();
        }
        columns(
            vec![section.into_any_element()],
            vec![
                panel("Project harness policy", None, Vec::new())
                    .child(prose("Only assigned harnesses are offered in the new-task composer for this project, and task.create rejects any other harness. Each harness is listed by its instances (accounts); selecting one assigns that harness and pins the account, and selecting another instance for the same harness replaces it. Auto-routing starts with the project default, then falls back to another assigned harness detected on an online runtime. A worker can still pick a different account for one task."))
                    .into_any_element(),
                routing_panel.into_any_element(),
            ],
        )
        .into_any_element()
    }
}
