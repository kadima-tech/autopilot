//! A project's applications (web app, mobile app, admin…): project-wide, so
//! the design canvas, planning and tickets all refer to one by its id. This
//! is the General page's panel to list, add and remove them; the list is the
//! project's `configuration.applications`, written by `project.application.save`.

use super::{empty, panel, prose, ProjectsScreen};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, Project};
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{Button, InputEvent, TextInput};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, SharedString, Subscription};
use serde_json::json;

/// The name field the panel adds applications from.
pub(super) struct ApplicationsField {
    pub name: Entity<TextInput>,
    _submit: Subscription,
}

impl ApplicationsField {
    pub fn new(cx: &mut Context<ProjectsScreen>) -> Self {
        let name = cx.new(|cx| TextInput::new("Application name, e.g. Web app", cx));
        let submit = cx.subscribe(&name, |this, _, _: &InputEvent, cx| {
            if let Some(id) = this.open.clone() {
                this.add_application(id, cx);
            }
        });
        Self {
            name,
            _submit: submit,
        }
    }
}

impl ProjectsScreen {
    pub(super) fn applications_panel(
        &mut self,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let field = self
            .application_field
            .get_or_insert_with(|| ApplicationsField::new(cx))
            .name
            .clone();
        let busy = self.applications.busy;
        let apps = project.applications();
        let id = project.id.clone();
        let mut body = panel("Applications", None, Vec::new()).child(prose(
            "The products this project contains. Each is project-wide: the design canvas \
             shows one at a time, and a project with none has a single implicit application. \
             The Project Lead proposes a new one when work belongs in its own product, and \
             links each to the repository it lives in once you approve.",
        ));
        if apps.is_empty() {
            body = body.child(empty("No applications yet. Add one to name the product."));
        }
        for app in apps {
            let (project_id, app_id) = (project.id.clone(), app.id.clone());
            let repository = project.application_repository(&app).map(|repo| format!("in {repo}"));
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().text_color(color(base.text)).child(app.name))
                    .children(repository.map(|repo| div().text_color(color(base.dim)).child(repo)))
                    .child(
                        Button::new(SharedString::from(format!("application-remove-{}", app.id)), "Remove")
                            .danger()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.remove_application(project_id.clone(), app_id.clone(), cx)
                            })),
                    ),
            );
        }
        body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().child(field))
                .child(
                    Button::new("application-add", "Add application")
                        .pending(busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.add_application(id.clone(), cx)
                        })),
                ),
        )
        .children(self.applications.banners())
        .into_any_element()
    }

    fn add_application(&mut self, project_id: String, cx: &mut Context<Self>) {
        let Some(field) = self.application_field.as_ref() else {
            return;
        };
        let name = field.name.read(cx).text().trim().to_owned();
        if name.is_empty() {
            self.applications.error = Some("Name the application.".into());
            cx.notify();
            return;
        }
        self.save_application(json!({ "projectId": project_id, "name": name }), true, cx);
    }

    fn remove_application(&mut self, project_id: String, id: String, cx: &mut Context<Self>) {
        self.save_application(
            json!({ "projectId": project_id, "applicationId": id, "remove": true }),
            false,
            cx,
        );
    }

    fn save_application(&mut self, payload: serde_json::Value, clear: bool, cx: &mut Context<Self>) {
        if self.applications.busy {
            return;
        }
        self.applications.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.application.save",
                    payload,
                    "Could not save the application.",
                ))
            },
            move |this, result, cx| {
                this.applications.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        if clear {
                            if let Some(field) = &this.application_field {
                                field.name.update(cx, |input, cx| input.set_text("", cx));
                            }
                        }
                        cx.emit(ScreenEvent::Refresh)
                    }
                    Ok(Err(error)) => this.applications.error = Some(error),
                    Err(error) => this.applications.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}
