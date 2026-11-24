//! The status bar's harness and usage inspector.
//!
//! Pressing the combined harness/allowance control opens an anchored popover,
//! not a modal. It carries one row for every detected harness ×
//! account/credential instance (an account several runtimes report appears once
//! through the shared-usage grouping) with its plan and a labelled bar and
//! percentage per window, or the money left for a credit account. Recorded
//! run usage lives on the workstream that spent it; the status bar keeps only
//! the active instance's visual meters.

use crate::shell::status_bar::HarnessSegment;
use autopilot_shared::api::Harness;
use autopilot_shared::harness::instances::{allowance_meters, stale_sentence, AllowanceMeter};
use autopilot_shared::harness::shared_usage_groups;
use autopilot_shared::present::{self, harness_tone, now_seconds, Tone};
use autopilot_shared::usage::{self, ActiveHarness};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{popover, Button, DotTone, EmptyNote, Meter, StatusDot, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, ElementId, EventEmitter, Window};

pub enum UsageEvent {
    /// Re-read harness detection and every account's allowance.
    Refresh,
}

impl EventEmitter<UsageEvent> for UsagePanel {}

pub struct UsagePanel {
    harnesses: Vec<Harness>,
    open: bool,
}

impl UsagePanel {
    pub fn new() -> Self {
        Self {
            harnesses: Vec::new(),
            open: false,
        }
    }

    /// Give the panel the detected harnesses. Recorded run usage belongs to the
    /// workstream, so the popover has no project scope or period to track.
    pub fn set_context(&mut self, harnesses: Vec<Harness>, cx: &mut Context<Self>) {
        let changed = harness_signature(&self.harnesses) != harness_signature(&harnesses);
        self.harnesses = harnesses;
        if changed || self.open {
            cx.notify();
        }
    }

    /// Show the anchored allowance panel.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        cx.notify();
    }

    /// Open or close from the combined control.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
        } else {
            self.open(cx);
        }
    }

    /// Re-render an open panel after a refresh; the data arrives from the
    /// workspace, not a fetch of its own.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    fn render_allowances(&self) -> Vec<AnyElement> {
        let base = theme().base;
        let installed: Vec<&Harness> = self.harnesses.iter().filter(|h| h.installed).collect();
        if installed.is_empty() {
            return vec![
                EmptyNote::new("No harness is detected on a connected runtime.").into_any_element(),
            ];
        }
        let mut elements: Vec<AnyElement> = Vec::new();
        for harness in installed {
            if harness.instances.is_empty() {
                elements.push(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .py(px(4.))
                        .child(
                            div()
                                .flex_none()
                                .pt(px(3.))
                                .child(StatusDot::new(harness_tone(&harness.status).into())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(harness.name.clone())
                                .child(
                                    div()
                                        .text_size(text::small())
                                        .text_color(color(base.faint))
                                        .child("No account is connected."),
                                ),
                        )
                        .into_any_element(),
                );
                continue;
            }
            for group in shared_usage_groups(harness) {
                let usage = &group.usage;
                let tone: DotTone = usage::account_tone(usage).into();
                let meters = allowance_meters(usage);
                let plan = usage.plan_label().map(str::to_owned);
                let stale = stale_sentence(usage, now_seconds());
                let detail = usage
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|detail| !detail.is_empty());
                let mut hint = vec![group.allowance_line(harness), group.runtime_note()];
                if let Some(detail) = detail {
                    hint.push(detail.to_owned());
                }
                hint.extend(stale.clone());
                if let Some(checked) = usage.fetched_at.as_deref().filter(|_| stale.is_none()) {
                    hint.push(format!(
                        "Checked {}",
                        present::relative_time(checked, now_seconds())
                    ));
                }
                if group.needs_sign_in {
                    if let Some(command) = autopilot_shared::present::login_command(
                        harness,
                        group.config_path.as_deref(),
                    ) {
                        hint.push(command);
                    }
                }

                let mut lines = vec![div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(color(base.text))
                            .child(format!("{} · {}", harness.name, group.title)),
                    )
                    .children(plan.map(Tag::new))
                    .when(group.shared(), |el| {
                        el.child(Tag::new(format!("{} runtimes", group.runtimes.len())))
                    })
                    .into_any_element()];
                if meters.is_empty() {
                    let (line, tone) = match detail {
                        Some(detail) => (detail.to_owned(), base.faint),
                        None if group.needs_sign_in => {
                            ("No account is connected.".to_owned(), base.amber)
                        }
                        None if usage.plan_label().is_some() => {
                            ("No usage windows reported.".to_owned(), base.faint)
                        }
                        None => ("No usage reported.".to_owned(), base.faint),
                    };
                    lines.push(
                        div()
                            .text_size(text::small())
                            .text_color(color(tone))
                            .child(line)
                            .into_any_element(),
                    );
                } else {
                    lines.push(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(14.))
                            .children(meters.into_iter().map(popover_meter))
                            .into_any_element(),
                    );
                }
                if let Some(stale) = stale {
                    lines.push(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.amber))
                            .child(stale)
                            .into_any_element(),
                    );
                }
                elements.push(
                    div()
                        .id(ElementId::Name(
                            format!("usage-allowance-{}", group.key).into(),
                        ))
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .py(px(4.))
                        .tooltip(autopilot_ui::tooltip(hint.join(" · ")))
                        .child(div().flex_none().pt(px(3.)).child(StatusDot::new(tone)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .children(lines),
                        )
                        .into_any_element(),
                );
            }
        }
        elements
    }
}

impl UsagePanel {
    /// The anchored allowance panel, rendered above the combined control.
    pub fn popover(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<[AnyElement; 2]> {
        if !self.open {
            return None;
        }
        let base = theme().base;
        let viewport = window.viewport_size();
        let panel_height = (f32::from(viewport.height) * 0.78).clamp(320., 620.);
        let body_height = (panel_height - 110.).max(180.);
        let dismiss = cx.entity().downgrade();
        let title = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .border_b_1()
            .border_color(color(base.line))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child("Harness & usage"),
            )
            .child(
                div()
                    .id("usage-inspector-close")
                    .flex_none()
                    .px(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(color(base.faint))
                    .hover(|el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
                    .child("✕"),
            );
        let body = div()
            .id("usage-inspector-body")
            .flex_1()
            .min_h_0()
            .max_h(px(body_height))
            .overflow_y_scroll()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(self.render_allowances());
        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(10.))
            .border_t_1()
            .border_color(color(base.line))
            .child(div().flex_1())
            .child(
                Button::new("usage-refresh", "Refresh")
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(UsageEvent::Refresh))),
            )
            .child(
                Button::new("usage-close", "Close")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            );
        let panel = popover::surface("usage-inspector")
            .w(px(600.))
            .max_h(px(panel_height))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(title)
            .child(body)
            .child(footer);
        Some(popover::popover_above(
            "usage-inspector",
            window,
            move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.close(cx));
            },
            panel,
        ))
    }
}

/// One window in the popover: a labelled bar and its percentage, or the
/// balance line for a credit-metered account.
fn popover_meter(meter: AllowanceMeter) -> AnyElement {
    let base = theme().base;
    match meter.percent {
        Some(percent) => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(meter.label),
            )
            .child(
                Meter::new(percent / 100.)
                    .width(px(64.))
                    .height(px(5.))
                    .tone(meter.tone),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(theme().tone(meter.tone)))
                    .child(meter.line),
            )
            .into_any_element(),
        None => div()
            .text_size(text::small())
            .text_color(color(theme().tone(meter.tone)))
            .child(meter.line)
            .into_any_element(),
    }
}

/// The status bar's harness readout, labelled by harness and model title, with
/// the active instance's windows in the same control.
pub fn harness_segment(harnesses: &[Harness], active: &ActiveHarness) -> HarnessSegment {
    let status = active.status(harnesses);
    let allowance = active.allowance(harnesses, now_seconds());
    let (summary, compact, tone, stale, meters) = match &allowance {
        Some(allowance) => (
            allowance.summary.clone(),
            if allowance.meters.is_empty() {
                "no usage reported".to_owned()
            } else {
                String::new()
            },
            allowance.tone,
            allowance.stale.clone(),
            allowance.meters.clone(),
        ),
        None if active.adapter.is_none() => (
            "every account".to_owned(),
            "every account".to_owned(),
            Tone::Faint,
            None,
            Vec::new(),
        ),
        None => (
            "usage not reported".to_owned(),
            "usage not reported".to_owned(),
            Tone::Faint,
            None,
            Vec::new(),
        ),
    };
    HarnessSegment {
        label: status.label,
        model: status.model,
        health: status.health,
        detail: status.detail,
        allowance: summary,
        compact,
        meters,
        allowance_tone: tone,
        stale,
    }
}

fn harness_signature(harnesses: &[Harness]) -> String {
    harnesses
        .iter()
        .map(|harness| {
            let instances = harness
                .instances
                .iter()
                .map(|instance| {
                    format!(
                        "{}:{}:{}:{}:{}:{}",
                        instance.id,
                        instance.usage.status,
                        instance.usage.stale as u8,
                        instance.usage.windows.len(),
                        instance.usage_key.as_deref().unwrap_or(""),
                        instance.credential_status.as_deref().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{}:{}:{}:{instances}",
                harness.id, harness.status, harness.name
            )
        })
        .collect::<Vec<_>>()
        .join("|")
}
