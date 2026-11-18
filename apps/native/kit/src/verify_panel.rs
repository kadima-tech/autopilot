//! The reviewer's checks on a piece of work: run its tests, run the app (with
//! fake or real data) and take a screenshot, each from the project's playbook,
//! so a change can be judged without opening a terminal. The Engineering view
//! shows it as a tab and the ticket page shows it beside the work.

use crate::WriteStatus;
use autopilot_shared::api::{command_outcome, ApiClient, Project};
use autopilot_shared::verify::{self, VerifyAction, VerifyOutcome};
use autopilot_ui::{hint_text, mono, Button};
use gpui::{div, prelude::*, px, ClickEvent, Context, IntoElement, Render, SharedString, Window};

/// The checks for one workstream. The panel is pointed at the work on screen
/// with [`VerifyPanel::show`].
pub struct VerifyPanel {
    client: ApiClient,
    workstream_id: String,
    project_name: String,
    actions: Vec<VerifyAction>,
    running: Option<VerifyAction>,
    status: WriteStatus,
    last: Option<(VerifyAction, VerifyOutcome)>,
}

impl VerifyPanel {
    pub fn new(client: ApiClient) -> Self {
        Self {
            client,
            workstream_id: String::new(),
            project_name: String::new(),
            actions: Vec::new(),
            running: None,
            status: WriteStatus::default(),
            last: None,
        }
    }

    /// Point the panel at a workstream of `project`. The same work keeps its
    /// last result; other work starts clean.
    pub fn show(&mut self, workstream_id: &str, project: Option<&Project>) {
        if self.workstream_id != workstream_id {
            self.workstream_id = workstream_id.to_owned();
            self.running = None;
            self.status = WriteStatus::default();
            self.last = None;
        }
        self.project_name = project.map(|p| p.name.clone()).unwrap_or_default();
        self.actions = project
            .map(|p| {
                verify::available(p.effective_configuration.as_ref().unwrap_or(&p.configuration))
            })
            .unwrap_or_default();
    }

    fn run(&mut self, action: VerifyAction, cx: &mut Context<Self>) {
        if self.running.is_some() || self.workstream_id.is_empty() {
            return;
        }
        self.running = Some(action);
        self.status.start();
        self.status.note = Some(action.pending().to_owned());
        self.last = None;
        let id = self.workstream_id.clone();
        let request_id = id.clone();
        crate::screen::fetch(
            &self.client,
            cx,
            move |client| client.verify_workstream(&request_id, action, None),
            move |this, result, _| {
                if this.workstream_id != id {
                    return;
                }
                this.running = None;
                this.status = WriteStatus::default();
                match command_outcome(result, "Could not run that.") {
                    Ok(result) => this.last = Some((action, verify::outcome(result.as_ref()))),
                    Err(error) => this.status.error = Some(error),
                }
            },
        );
        cx.notify();
    }
}

impl Render for VerifyPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = self.actions.iter().map(|action| {
            let action = *action;
            Button::new(
                SharedString::from(format!("verify-{}", action.key())),
                action.label(),
            )
            .disabled(self.running.is_some())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.run(action, cx)))
        });
        let result = self.last.as_ref().map(|(action, outcome)| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(format!("{}: {}", action.label(), outcome.detail))
                .when(outcome.screenshot_kept, |el| {
                    el.child(hint_text(
                        "The screenshot is kept with this work: see the run's images on the ticket.",
                    ))
                })
                .when(!outcome.output.is_empty(), |el| {
                    el.child(mono(outcome.output.clone()))
                })
        });
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().flex().flex_wrap().gap(px(6.)).children(buttons))
            .when(self.actions.is_empty(), |el| {
                el.child(hint_text(format!(
                    "{} has no run, test or screenshot commands yet. Add them to the project's playbook to check work here.",
                    if self.project_name.is_empty() { "This project" } else { self.project_name.as_str() }
                )))
            })
            .children(self.status.banners())
            .children(result)
    }
}
