//! The Harnesses tab: which harness instances (accounts) a project may use,
//! its default harness and a model per harness, saved with `project.update`
//! as the web does. A removed model is never substituted; Save stays
//! disabled until the user picks a supported one.

use super::{columns, empty, panel, prose, run_command, ProjectsScreen};
use crate::screen::{self, ScreenEvent};
use autopilot_shared::api::{Harness, Project};
use autopilot_shared::projects::harness::{
    self, catalog_note, instance_options, model_options, model_support, ready_adapters,
    ready_harnesses, refresh_models_payload, save_payload, stale_accounts, unsupported_models,
    HarnessDraft, HarnessPolicy, ModelSupport,
};
use autopilot_shared::projects::plural;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Checkbox, Field, Select, Tag};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString, Window,
};
use serde_json::{json, Value};

impl ProjectsScreen {
    fn ready(&self) -> Vec<&Harness> {
        ready_harnesses(&self.harnesses)
    }

    /// The draft being edited for `project`, or one read from its policy.
    fn harness_draft(&self, project: &Project) -> HarnessDraft {
        match &self.harness.draft {
            Some(draft) if self.harness.project_id == project.id => draft.clone(),
            _ => HarnessDraft::initial(
                &HarnessPolicy::read(&project.configuration),
                &ready_adapters(&self.ready()),
            ),
        }
    }

    /// The tab's count: instances assigned in the draft.
    pub(super) fn harness_assigned(&self, project: &Project) -> usize {
        let draft = self.harness_draft(project);
        let ready = self.ready();
        instance_options(&ready)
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
        let Some(project) = self.project(project_id).cloned() else {
            return;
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
        let Some(project) = self.project(&project_id).cloned() else {
            return;
        };
        let draft = self.harness_draft(&project);
        let ready = self.ready();
        let policy = HarnessPolicy::read(&project.configuration);
        let (configuration, saved) = harness::save(&project.configuration, &policy, &draft, &ready);
        self.harness.project_id = project.id.clone();
        self.harness.status.start();
        let payload = save_payload(&project.id, configuration);
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.update",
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
                        this.harness.status.note =
                            Some("Harness, account and model assignment saved.".to_owned());
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Ok(Err(error)) => this.harness.status.error = Some(error),
                    Err(error) => this.harness.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn refresh_models(&mut self, harness: &Harness, cx: &mut Context<Self>) {
        let payload = refresh_models_payload(harness);
        self.harness.refreshing = Some(harness.id.clone());
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "harness.models.refresh",
                    payload,
                    "The model list could not be refreshed.",
                ))
            },
            |this, result, cx| {
                this.harness.refreshing = None;
                match result {
                    Ok(Ok(_)) => cx.emit(ScreenEvent::Refresh),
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let ready = self.ready();
        let adapters = ready_adapters(&ready);
        let policy = HarnessPolicy::read(&project.configuration);
        let draft = self.harness_draft(project);
        let options = instance_options(&ready);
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
                let is_default = selected && draft.configured_default() == Some(option.adapter());
                let (project_id, instance_id) = (pid.clone(), option.instance.id.clone());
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
                                Checkbox::new(("harness-instance", ix), option.title().to_owned())
                                    .checked(selected)
                                    .disabled(busy)
                                    .on_toggle(cx.listener(move |this, on: &bool, _, cx| {
                                        let (on, instance_id) = (*on, instance_id.clone());
                                        this.edit_harness(
                                            &project_id,
                                            move |d, ready| {
                                                if let Some(o) = instance_options(ready)
                                                    .iter()
                                                    .find(|o| o.instance.id == instance_id)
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
                            .child(option.sub()),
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
                            .child(option.usage()),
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
            for (ix, h) in allowed.iter().enumerate() {
                let adapter = h.adapter.clone().unwrap_or_default();
                let value = draft.model(&adapter).to_owned();
                let choices = model_options(h, &value);
                let normalized = harness::normalize_model(&value, &adapter).unwrap_or_default();
                let selected = choices.iter().position(|o| o.value == normalized);
                let values: Vec<String> = choices.iter().map(|o| o.value.clone()).collect();
                let support = model_support(&adapter, &value, h.models.as_ref());
                let (model_pid, refresh) = (pid.clone(), (*h).clone());
                let refreshing = self.harness.refreshing.as_deref() == Some(h.id.as_str());
                policy_box = policy_box.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(Field::new(
                            SharedString::from(format!("{} model", h.name)),
                            Select::new(("project-model", ix))
                                .options(choices.iter().map(|o| o.label.clone()))
                                .selected(selected)
                                .disabled(busy)
                                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                    let (adapter, value) = (
                                        adapter.clone(),
                                        values.get(*ix).cloned().unwrap_or_default(),
                                    );
                                    this.edit_harness(
                                        &model_pid,
                                        move |d, _| d.set_model(&adapter, &value),
                                        cx,
                                    )
                                })),
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().flex_1().child(hint_text(match &support {
                                    ModelSupport::Unsupported(message)
                                    | ModelSupport::Unknown(message) => message.clone(),
                                    _ => catalog_note(h),
                                })))
                                .child(
                                    Button::new(("project-model-refresh", ix), "Refresh list")
                                        .pending(refreshing)
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                this.refresh_models(&refresh, cx)
                                            },
                                        )),
                                ),
                        ),
                );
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
        policy_box = policy_box.children(status.banners());
        let unsupported = unsupported_models(&draft, &ready);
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
