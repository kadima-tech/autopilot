//! The Planning header's deployments: every environment's tracked status
//! (production first among them), the newest release with what its agent
//! reported, and the Release button that starts the release agent.
//!
//! The ledger is read when the project opens, on every `board` hint (a
//! release starting, a report, a declared environment) and once a minute, so
//! a deployment that changes outside Autopilot shows without a click.

use super::PlanningScreen;
use autopilot_kit::release;
use autopilot_kit::screen;
use autopilot_shared::api::run_command;
use autopilot_shared::environments::{
    release_action, start_release_command, EnvironmentLedger, ReleaseAction,
};
use autopilot_shared::present::now_seconds;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context};
use std::time::Duration;

/// How often the header reads the ledger again; the server reuses a
/// provider's reading for a minute, so a shorter period reads nothing new.
pub(super) const REFRESH: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Deployments {
    /// The project the ledger was read for.
    key: String,
    ledger: Option<EnvironmentLedger>,
    error: Option<String>,
    read: screen::Coalesced,
    starting: bool,
    /// What the last press of Release answered: started, or why not.
    notice: Option<Result<String, String>>,
    show_steps: bool,
}

impl PlanningScreen {
    /// Read the open project's environment ledger. One read in flight; one
    /// asked for meanwhile runs after it lands.
    pub(super) fn load_deployments(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.deployments.key != project {
            self.deployments = Deployments { key: project.clone(), ..Deployments::default() };
        }
        if !self.deployments.read.start() {
            return;
        }
        let id = project.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.environment_ledger(&id),
            move |this, result, cx| {
                let again = this.deployments.read.finish();
                if this.deployments.key == project {
                    match result {
                        Ok(ledger) => {
                            this.deployments.ledger = Some(ledger);
                            this.deployments.error = None;
                        }
                        Err(error) => this.deployments.error = Some(error.message()),
                    }
                }
                if again {
                    this.load_deployments(cx);
                }
                cx.notify();
            },
        );
    }

    fn start_release(&mut self, cx: &mut Context<Self>) {
        let Some(ledger) = self.deployments.ledger.as_ref() else {
            return;
        };
        let ReleaseAction::Start { environment_id, environment_name } = release_action(ledger) else {
            return;
        };
        if self.deployments.starting {
            return;
        }
        self.deployments.starting = true;
        self.deployments.notice = None;
        let (kind, payload) = start_release_command(&ledger.project_id, &environment_id);
        let project = self.deployments.key.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(run_command(&client, kind, payload, "Could not start the release.")),
            move |this, result, cx| {
                if this.deployments.key != project {
                    return;
                }
                this.deployments.starting = false;
                let result = result.map_err(|error| error.message()).and_then(|answer| answer);
                this.deployments.notice = Some(result.map(|_| {
                    format!("The release agent is checking {environment_name}. Each check and step shows below as it reports.")
                }));
                this.deployments.show_steps = true;
                this.load_deployments(cx);
                cx.notify();
            },
        );
    }

    /// The Release button for the toolbar, when the project's ledger is read.
    pub(super) fn release_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ledger = self.deployments.ledger.as_ref()?;
        let action = release_action(ledger);
        let button = Button::new("planning-release", "Release")
            .pending(self.deployments.starting || action == ReleaseAction::Running)
            .pending_label(if action == ReleaseAction::Running { "Releasing…" } else { "Starting…" });
        Some(
            match action {
                ReleaseAction::Start { environment_name, .. } => button
                    .primary()
                    .tooltip_text(format!(
                        "Start the release agent: it runs the pre-release checks and, if nothing blocks, releases to {environment_name} by the project's runbook."
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.start_release(cx))),
                ReleaseAction::Running => button.tooltip_text("A release is running; its steps show below."),
                ReleaseAction::Unavailable(why) => button.disabled(true).tooltip_text(why),
            }
            .into_any_element(),
        )
    }

    /// The status row under the toolbar: each environment's status, the
    /// newest release and, when there is no runbook, the sentence that says so.
    pub(super) fn render_deployments(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let base = theme().base;
        let deployments = &self.deployments;
        let Some(ledger) = deployments.ledger.as_ref() else {
            return deployments.error.as_ref().map(|error| {
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(format!("Deployment status can't be read: {error}"))
                    .into_any_element()
            });
        };
        let now = now_seconds();
        let latest = ledger.releases.first();
        let note = match (&deployments.notice, release_action(ledger)) {
            (Some(Err(error)), _) => Some((error.clone(), base.red)),
            (Some(Ok(started)), ReleaseAction::Running) => Some((started.clone(), base.dim)),
            (_, ReleaseAction::Unavailable(why)) => Some((why, base.faint)),
            _ => None,
        };
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child("Deployments"),
            )
            .child(if ledger.environments.is_empty() {
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child("No environments are tracked for this project yet.")
                    .into_any_element()
            } else {
                release::status_chips(ledger, now)
            });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(row)
                .when_some(latest, |el, latest| {
                    let steps = !latest.steps.is_empty();
                    let open = steps && (deployments.show_steps || latest.status == "running");
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().child(release::release_row(latest, now)))
                            .when(steps && latest.status != "running", |el| {
                                el.child(
                                    Button::new(
                                        "planning-release-steps",
                                        if open { "Hide steps" } else { "Show steps" },
                                    )
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.deployments.show_steps = !this.deployments.show_steps;
                                        cx.notify();
                                    })),
                                )
                            }),
                    )
                    .when(open, |el| el.child(release::release_steps(latest)))
                })
                .when_some(note, |el, (note, tone)| {
                    el.child(div().text_size(text::small()).text_color(color(tone)).child(note))
                })
                .into_any_element(),
        )
    }
}
