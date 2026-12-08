//! The reviewer's checks on a piece of work: run its tests, run the app (with
//! fake or real data) and take a screenshot, each from the project's playbook,
//! so a change can be judged without opening a terminal. The Engineering view
//! shows it as a tab and the ticket page shows it beside the work.
//!
//! The control plane picks the computer: the one that ran the work, or another
//! online one that prepares a checkout first. The panel says which one ran it
//! and why a step did not run; it offers no choice of computer.

use crate::WriteStatus;
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::checks;
use autopilot_shared::verify::{self, VerifyAction, VerifyOutcome, VerifyProgress};
use autopilot_ui::{hint_text, mono, Button, CheckRow};
use gpui::{div, prelude::*, px, ClickEvent, Context, IntoElement, Render, SharedString, Window};
use std::time::Duration;

/// How often a running step's progress is read.
const POLL: Duration = Duration::from_millis(700);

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

    /// Show a step running or finished without asking the control plane, for
    /// a fixture rendering of the panel's states.
    pub fn show_state(
        &mut self,
        actions: Vec<VerifyAction>,
        running: Option<(VerifyAction, VerifyProgress)>,
        last: Option<(VerifyAction, VerifyOutcome)>,
    ) {
        self.actions = actions;
        self.status = WriteStatus::default();
        self.running = running.as_ref().map(|(action, _)| *action);
        if let Some((action, progress)) = running {
            self.status.busy = true;
            self.status.note = Some(progress.line(action).unwrap_or_else(|| action.pending().to_owned()));
        }
        self.last = last;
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
                match verify::reply(result, "Could not run that.") {
                    Ok(outcome) => this.last = Some((action, outcome)),
                    Err(error) => this.status.error = Some(error),
                }
            },
        );
        self.poll(action, cx);
        cx.notify();
    }

    /// Read what the running step is doing (preparing a checkout, running)
    /// until it finishes.
    fn poll(&mut self, action: VerifyAction, cx: &mut Context<Self>) {
        let (workstream, client) = (self.workstream_id.clone(), self.client.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(POLL).await;
            let request = workstream.clone();
            let progress = cx
                .background_executor()
                .spawn(async move { client.verify_status(&request) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.workstream_id != workstream || this.running != Some(action) {
                    return;
                }
                if let Some(line) = progress.ok().and_then(|progress| progress.line(action)) {
                    this.status.note = Some(line);
                }
                this.poll(action, cx);
                cx.notify();
            });
        })
        .detach();
    }
}

/// A finished step as a check row (Retry when it failed), then where it ran
/// and what it printed.
fn render_outcome(
    action: VerifyAction,
    outcome: &VerifyOutcome,
    retry: Option<Button>,
) -> impl IntoElement {
    let state = checks::outcome_state(outcome);
    let row = CheckRow::new(
        SharedString::from(format!("verify-outcome-{}", action.key())),
        state,
        action.label(),
    )
    .detail(checks::outcome_detail(outcome));
    let row = match retry.filter(|_| state.retryable()) {
        Some(retry) => row.action(retry),
        None => row,
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(row)
        .children(outcome.ran_on().map(hint_text))
        .when(outcome.screenshot_kept, |el| {
            el.child(hint_text(
                "The screenshot is kept with this work: see the run's images on the ticket.",
            ))
        })
        .when(!outcome.output.is_empty(), |el| el.child(mono(outcome.output.clone())))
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
            .pending(self.running == Some(action))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.run(action, cx)))
        });
        let result = self.last.as_ref().map(|(action, outcome)| {
            let again = *action;
            let retry = Button::new(
                SharedString::from(format!("verify-retry-{}", action.key())),
                "Retry",
            )
            .disabled(self.running.is_some())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.run(again, cx)));
            render_outcome(*action, outcome, Some(retry))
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
