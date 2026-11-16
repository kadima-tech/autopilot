//! New design (`NewDesignDialog.tsx`): project, title, what to design, the
//! entry route and screens in scope. It posts `projectTask.create` with Needs
//! design, re-reads the board and hands back the design ticket it made.

use autopilot_kit::WriteStatus;
use autopilot_kit::screen;
use autopilot_shared::api::{run_command, ApiClient, Project};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::projects::new_design::{
    count_choices, created_design, default_project, payload, COUNT_HINT, COUNT_LABEL,
    DEFAULT_COUNT, FAILED, INTRO, LANDING_HINT, OBJECTIVE_LABEL, OBJECTIVE_PLACEHOLDER,
    ROUTE_LABEL, ROUTE_PLACEHOLDER, SCREENS_HINT, SCREENS_LABEL, SCREENS_PLACEHOLDER, SUBMIT,
    TITLE, TITLE_PLACEHOLDER,
};
use autopilot_ui::text_input::{Newline, Submit};
use autopilot_ui::{hint_text, Button, Dialog, Field, InputEvent, Select, TextInput};
use gpui::{
    div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, Focusable, Subscription, Window,
};

pub enum NewDesignEvent {
    Close,
    Created {
        project: String,
        tasks: Vec<ProjectTask>,
        design: Option<String>,
    },
}

pub struct NewDesignDialog {
    client: ApiClient,
    projects: Vec<Project>,
    project_id: String,
    title: Entity<TextInput>,
    objective: Entity<TextInput>,
    route: Entity<TextInput>,
    screens: Entity<TextInput>,
    count: i64,
    status: WriteStatus,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<NewDesignEvent> for NewDesignDialog {}

impl NewDesignDialog {
    pub fn new(
        client: ApiClient,
        projects: Vec<Project>,
        scope: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| TextInput::new(TITLE_PLACEHOLDER, cx));
        let objective = cx.new(|cx| TextInput::new(OBJECTIVE_PLACEHOLDER, cx).multiline(5));
        let route = cx.new(|cx| TextInput::new(ROUTE_PLACEHOLDER, cx));
        let screens = cx.new(|cx| TextInput::new(SCREENS_PLACEHOLDER, cx).multiline(3));
        window.focus(&title.focus_handle(cx));
        // Enter submits from a one-line field and ⌘Enter from any, as a form.
        let submit_on = |now_only: bool| {
            move |this: &mut Self, _, event: &InputEvent, cx: &mut Context<Self>| {
                if matches!(event, InputEvent::Submit { now } if *now || !now_only) {
                    this.submit(cx)
                }
            }
        };
        let inputs = vec![
            cx.subscribe(&title, submit_on(false)),
            cx.subscribe(&route, submit_on(false)),
            cx.subscribe(&objective, submit_on(true)),
            cx.subscribe(&screens, submit_on(true)),
        ];
        Self {
            project_id: default_project(&projects, scope),
            client,
            projects,
            title,
            objective,
            route,
            screens,
            count: DEFAULT_COUNT,
            status: WriteStatus::default(),
            _inputs: inputs,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(NewDesignEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        let read = |input: &Entity<TextInput>| input.read(cx).text().to_owned();
        let body = payload(
            &self.project_id,
            &read(&self.title),
            &read(&self.objective),
            &read(&self.route),
            &read(&self.screens),
            self.count,
        );
        let body = match body {
            Ok(body) => body,
            Err(error) => {
                self.status = WriteStatus {
                    error: Some(error.to_owned()),
                    ..Default::default()
                };
                cx.notify();
                return;
            }
        };
        let project = self.project_id.clone();
        self.status = WriteStatus {
            busy: true,
            ..Default::default()
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let created = run_command(&client, "projectTask.create", body, FAILED);
                let tasks = match &created {
                    Ok(_) => client.project_tasks().ok(),
                    Err(_) => None,
                };
                Ok((created, tasks))
            },
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok((Ok(result), tasks)) => {
                        let tasks = tasks.unwrap_or_default();
                        let design = created_design(&tasks, result.as_ref()).map(|t| t.id.clone());
                        cx.emit(NewDesignEvent::Created {
                            project,
                            tasks,
                            design,
                        });
                    }
                    Ok((Err(error), _)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /// Enter in a multi-line field is a newline, as in the web's textareas.
    fn textarea(&self, input: &Entity<TextInput>) -> gpui::Div {
        let field = input.clone();
        div().child(input.clone()).capture_action(
            move |_: &Submit, window: &mut Window, cx: &mut gpui::App| {
                if field.read(cx).is_composing() {
                    return;
                }
                cx.stop_propagation();
                window.dispatch_action(Box::new(Newline), cx);
            },
        )
    }
}

impl Render for NewDesignDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.status.busy;
        let ids: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
        let selected = ids.iter().position(|id| *id == self.project_id);
        let project = Select::new("design-project")
            .options(self.projects.iter().map(|p| p.name.clone()))
            .selected(selected)
            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(id) = ids.get(*ix) {
                    this.project_id = id.clone();
                    cx.notify();
                }
            }));
        let context = div()
            .flex()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Field::new(ROUTE_LABEL, self.route.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Field::new(SCREENS_LABEL, self.textarea(&self.screens))),
            );
        let counts: Vec<i64> = (1..=8).collect();
        let selected_count = counts.iter().position(|count| *count == self.count);
        let count = Select::new("design-count")
            .options(count_choices())
            .selected(selected_count)
            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(value) = counts.get(*ix) {
                    this.count = *value;
                    cx.notify();
                }
            }));
        let mut dialog = Dialog::new("new-design-dialog", TITLE)
            .child(hint_text(INTRO))
            .child(Field::new("Project", project))
            .child(Field::new("Title", self.title.clone()))
            .child(Field::new(OBJECTIVE_LABEL, self.textarea(&self.objective)))
            .child(context)
            .child(Field::new(COUNT_LABEL, count))
            .child(hint_text(COUNT_HINT))
            .child(hint_text(SCREENS_HINT))
            .child(hint_text(LANDING_HINT))
            .children(self.status.banners());
        if !busy {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        dialog
            .footer(
                Button::new("new-design-cancel", "Cancel")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("new-design-submit", SUBMIT)
                    .primary()
                    .disabled(self.project_id.is_empty())
                    .pending(busy)
                    .pending_label("Creating…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
            )
    }
}
