//! The Harnesses tab: the shared harness editor for this project, beside the
//! project's own Jev routing key. Earlier text: which harness instances (accounts) a project may use,
//! its default harness and, per assigned harness, its account and model in
//! the shared picker, saved with `project.update` as the web does. A removed
//! model is never substituted; Save stays disabled until the user picks a
//! supported one.

use super::{columns, harness_editor::HarnessEditor, panel, prose, ProjectsScreen};
use autopilot_kit::jev_key::{JevKeyChanged, JevKeyField};
use autopilot_kit::screen::ScreenEvent;
use autopilot_shared::api::{run_command, Project};
use autopilot_shared::jev_key;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{hint_text, Tag};
use gpui::{div, prelude::*, px, AnyElement, App, Context, Entity, Window};
use serde_json::json;

impl ProjectsScreen {
    /// The tab's account count, from the project's editor once it exists.
    pub(super) fn harness_assigned(&self, project: &Project, cx: &App) -> usize {
        match &self.harness_editor {
            Some((id, editor)) if *id == project.id => editor.read(cx).assigned_count(),
            _ => 0,
        }
    }

    /// The editor for `project`, created once per opened project.
    fn harness_editor_for(&mut self, project: &Project, cx: &mut Context<Self>) -> Entity<HarnessEditor> {
        if let Some((id, editor)) = &self.harness_editor {
            if *id == project.id {
                let (editor, project, harnesses) = (editor.clone(), project.clone(), self.harnesses.clone());
                editor.update(cx, |editor, cx| {
                    editor.set_harnesses(harnesses, cx);
                    editor.set_project(project, cx);
                });
                return editor;
            }
        }
        let (client, harnesses, owned) = (self.client.clone(), self.harnesses.clone(), project.clone());
        let editor = cx.new(|_| HarnessEditor::for_project(client, harnesses, owned));
        self._harness_events = Some(cx.subscribe(&editor, |_, _, event: &ScreenEvent, cx| cx.emit(event.clone())));
        self.harness_editor = Some((project.id.clone(), editor.clone()));
        editor
    }

    /// The Jev key field for `project`, created once per opened project so
    /// a key typed for one is never saved to another.
    fn routing_key_for(&mut self, project: &Project, cx: &mut Context<Self>) -> Entity<JevKeyField> {
        let removable = project.routing.as_ref().is_some_and(|routing| jev_key::project_removable(&routing.jev));
        let field = match &self.routing_key {
            Some((id, field)) if *id == project.id => field.clone(),
            _ => {
                let (client, pid) = (self.client.clone(), project.id.clone());
                let field = cx.new(|cx| {
                    JevKeyField::new(
                        client,
                        jev_key::PROJECT_NOTES,
                        jev_key::PROJECT_FIELD_HINT,
                        move |client, key| {
                            let payload = json!({ "projectId": pid, "jevApiKey": key });
                            run_command(client, "project.routing.save", payload, "Could not save the Jev key.").map(|_| ())
                        },
                        cx,
                    )
                });
                self._routing_key_events = Some(cx.subscribe(&field, |_, _, _: &JevKeyChanged, cx| cx.emit(ScreenEvent::Refresh)));
                self.routing_key = Some((project.id.clone(), field.clone()));
                field
            }
        };
        field.update(cx, |field, cx| field.set_removable(removable, cx));
        field
    }

    pub(super) fn harnesses_tab(
        &mut self,
        project: &Project,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let editor = self.harness_editor_for(project, cx);
        let key_field = self.routing_key_for(project, cx);
        let jev = project.routing.as_ref().map(|routing| routing.jev.clone()).unwrap_or_default();
        let routing_panel = panel("Automatic model routing", None, Vec::new())
            .child(prose(
                "An explicit model, or one saved above for the harness, always wins. Otherwise Jev chooses from the active harness's live model list. If Jev is missing, slow or returns something the harness cannot run, the task starts on the harness default and the fallback is visible in its history.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(Tag::new(jev_key::tag(jev.configured)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(color(base.dim))
                            .child(jev_key::project_line(&jev)),
                    ),
            )
            .child(key_field)
            .when(!jev.endpoint.is_empty(), |el| {
                el.child(hint_text(format!(
                    "Endpoint: {} · model {} · timeout {} ms",
                    jev.endpoint, jev.model, jev.timeout_ms
                )))
            });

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
