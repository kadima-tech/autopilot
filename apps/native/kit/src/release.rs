//! What the Planning header and the project's Environments tab both show of
//! a project's deployments and releases: each environment's tracked status
//! as a chip, a release's one-line outcome and the steps the release agent
//! reported. The wording is `autopilot_shared::environments`.

use autopilot_shared::environments::{
    release_line, release_status_label, release_step_line, release_step_tone, release_tone,
    status_chip, EnvironmentLedger, ReleaseRecord,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, StatusDot};
use gpui::{div, prelude::*, px, AnyElement, SharedString};

/// Every environment's tracked deployment status, one chip each; the tooltip
/// says when it was read, or why it cannot be determined.
pub fn status_chips(ledger: &EnvironmentLedger, now: i64) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .children(ledger.environments.iter().map(|environment| {
            let chip = status_chip(environment, now);
            div()
                .id(SharedString::from(format!("environment-status-{}", environment.id)))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(10.))
                .border_1()
                .border_color(color(base.line))
                .bg(color(base.panel_2))
                .text_size(text::small())
                .text_color(color(base.dim))
                .child(StatusDot::new(chip.tone.into()))
                .child(chip.label)
                .tooltip(tooltip(chip.detail))
        }))
        .into_any_element()
}

/// A release's one-line outcome with its status.
pub fn release_row(release: &ReleaseRecord, now: i64) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(7.))
        .py(px(5.))
        .rounded(px(6.))
        .text_size(text::small())
        .text_color(color(base.dim))
        .child(StatusDot::new(release_tone(&release.status).into()))
        .child(div().flex_1().min_w_0().truncate().child(release_line(release, now)))
        .child(
            div()
                .text_size(px(9.5))
                .text_color(color(base.faint))
                .child(release_status_label(&release.status)),
        )
        .into_any_element()
}

/// What the release agent reported, in order: the status before, each check,
/// each runbook step and the status after.
pub fn release_steps(release: &ReleaseRecord) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .pl(px(20.))
        .children(release.steps.iter().map(|step| {
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .text_size(text::small())
                .text_color(color(base.dim))
                .child(div().pt(px(4.)).child(StatusDot::new(release_step_tone(step).into())))
                .child(div().flex_1().min_w_0().child(release_step_line(step)))
        }))
        .into_any_element()
}
