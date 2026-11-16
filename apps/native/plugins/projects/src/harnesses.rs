//! The Harnesses tab: the shared harness editor for this project, beside the
//! project-only Jev routing key. Earlier text: which harness instances (accounts) a project may use,
//! its default harness and, per assigned harness, its account and model in
//! the shared picker, saved with `project.update` as the web does. A removed
//! model is never substituted; Save stays disabled until the user picks a
//! supported one.

use super::{columns, harness_editor::HarnessEditor, panel, prose, ProjectsScreen};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, Project};
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{hint_text, Button, Field, Tag};
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, Window};
use serde_json::{json, Value};

impl ProjectsScreen {
    /// The tab's account count, from the project's editor once it exists.
    pub(super) fn harness_assigned(&self, project: &Project, cx: &App) -> usize {
        match &self.harness_editor {
            Some((id, editor)) if *id == project.id => editor.read(cx).assigned_count(),
            _ => 0,
        }
    }

    /// The editor for `project`, created once per opened project.
    fn harness_editor_for(
        &mut self,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> Entity<HarnessEditor> {
        if let Some((id, editor)) = &self.harness_editor {
            if *id == project.id {
                let (editor, project, harnesses) =
                    (editor.clone(), project.clone(), self.harnesses.clone());
                editor.update(cx, |editor, cx| {
                    editor.set_harnesses(harnesses, cx);
                    editor.set_project(project, cx);
                });
                return editor;
            }
        }
        let (client, harnesses, owned) =
            (self.client.clone(), self.harnesses.clone(), project.clone());
        let editor = cx.new(|_| HarnessEditor::for_project(client, harnesses, owned));
        self._harness_events = Some(cx.subscribe(&editor, |_, _, event: &ScreenEvent, cx| {
            cx.emit(event.clone())
        }));
        self.harness_editor = Some((project.id.clone(), editor.clone()));
        editor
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
        let editor = self.harness_editor_for(project, cx);
        let pid = project.id.clone();
        let busy = false;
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
            vec![editor.into_any_element()],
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
