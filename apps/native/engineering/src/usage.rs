//! The status bar's harness and usage inspector.
//!
//! Pressing the combined harness/allowance control opens an anchored popover,
//! not a modal. It carries the active harness's health, one row for every
//! detected harness × account/credential instance (an account several runtimes
//! report appears once through the shared-usage grouping) with a labelled bar
//! and percentage per window or the money left for a credit account, and the
//! project's recorded consumption broken down by task/run and harness/model.
//! The status bar keeps only the active instance's visual meters.

use autopilot_kit::screen::{self, section_head};
use crate::shell::status_bar::HarnessSegment;
use autopilot_shared::api::{ApiClient, Harness, UsageReport};
use autopilot_shared::harness::instances::{allowance_meters, AllowanceMeter};
use autopilot_shared::harness::shared_usage_groups;
use autopilot_shared::present::{self, harness_tone, now_seconds, plural, Tone};
use autopilot_shared::usage::{self, ActiveHarness};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, popover, Banner, Button, ChoiceBuilder, DotTone, EmptyNote, Meter, Segmented, StatusDot, Tag,
};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, ElementId, EventEmitter, Window};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const POLL: Duration = Duration::from_secs(30);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsagePeriod {
    Session,
    Week,
    Month,
    All,
}

impl UsagePeriod {
    pub const ALL: [UsagePeriod; 4] = [
        UsagePeriod::Session,
        UsagePeriod::Week,
        UsagePeriod::Month,
        UsagePeriod::All,
    ];

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|period| *period == self)
            .unwrap_or(0)
    }

    fn key(self) -> &'static str {
        match self {
            UsagePeriod::Session => "session",
            UsagePeriod::Week => "week",
            UsagePeriod::Month => "month",
            UsagePeriod::All => "all",
        }
    }

    fn label(self) -> &'static str {
        match self {
            UsagePeriod::Session => "Session",
            UsagePeriod::Week => "7 days",
            UsagePeriod::Month => "30 days",
            UsagePeriod::All => "All time",
        }
    }
}

pub enum UsageEvent {
    /// Open the project's Harnesses tab (or the Projects screen when there is
    /// no project in scope).
    Settings { project_id: Option<String> },
    /// Re-read harness detection and the report.
    Refresh,
}

impl EventEmitter<UsageEvent> for UsagePanel {}

#[derive(Default)]
struct Fetch {
    report: Option<UsageReport>,
    loading: bool,
    error: Option<String>,
    /// When this client last applied a reading, not when the runs happened.
    fetched_at: Option<i64>,
}

pub struct UsagePanel {
    client: ApiClient,
    /// The app session's start; the Session period is scoped to it.
    since_ms: i64,
    project_id: Option<String>,
    project_name: Option<String>,
    harnesses: Vec<Harness>,
    active: ActiveHarness,
    open: bool,
    period: UsagePeriod,
    detail: Fetch,
}

impl UsagePanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let panel = Self {
            client,
            since_ms: now_ms(),
            project_id: None,
            project_name: None,
            harnesses: Vec::new(),
            active: ActiveHarness::default(),
            open: false,
            period: UsagePeriod::Session,
            detail: Fetch::default(),
        };
        // The popover's recorded usage can change without a stream message of
        // its own, so an open reading refreshes on its own.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            let alive = this.update(cx, |this, cx| {
                if this.open {
                    this.fetch_detail(cx);
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        panel
    }

    /// Give the panel the current scope, the detected harnesses and the run's
    /// harness/model (or the project's default).
    pub fn set_context(
        &mut self,
        project_id: Option<String>,
        project_name: Option<String>,
        harnesses: Vec<Harness>,
        active: ActiveHarness,
        cx: &mut Context<Self>,
    ) {
        let project_changed = self.project_id != project_id;
        let harness_changed = harness_signature(&self.harnesses) != harness_signature(&harnesses);
        let active_changed = self.active != active;
        self.project_id = project_id;
        self.project_name = project_name;
        self.harnesses = harnesses;
        self.active = active;
        if project_changed {
            self.detail.report = None;
            if self.open {
                self.fetch_detail(cx);
            }
            cx.notify();
        } else if harness_changed || active_changed {
            cx.notify();
        }
    }

    /// Show the anchored allowance panel.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        self.fetch_detail(cx);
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

    /// Re-read the open period; the harness allowance comes from the catalog.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.fetch_detail(cx);
        }
        cx.notify();
    }

    fn set_period(&mut self, period: UsagePeriod, cx: &mut Context<Self>) {
        if self.period == period {
            return;
        }
        self.period = period;
        self.detail = Fetch::default();
        self.fetch_detail(cx);
        cx.notify();
    }

    fn fetch_detail(&mut self, cx: &mut Context<Self>) {
        if self.detail.loading {
            return;
        }
        self.detail.loading = true;
        self.detail.error = None;
        let project = self.project_id.clone();
        let (since, period) = match self.period {
            UsagePeriod::Session => (Some(self.since_ms), "session"),
            other => (None, other.key()),
        };
        let period = period.to_owned();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.usage(project.as_deref(), since, &period),
            |this, result, _| {
                this.detail.loading = false;
                match result {
                    Ok(report) => {
                        this.detail.report = Some(report);
                        this.detail.fetched_at = Some(now_ms());
                        this.detail.error = None;
                    }
                    Err(error) => this.detail.error = Some(error.to_string()),
                }
            },
        );
    }

    fn project_label(&self) -> String {
        self.project_name
            .clone()
            .unwrap_or_else(|| "All projects".to_owned())
    }

    fn render_harness_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let status = self.active.status(&self.harnesses);
        let health = status.health.tone();
        let base = theme().base;
        let mut elements: Vec<AnyElement> = Vec::new();
        let project_label = self.project_label();
        elements
            .push(section_head("Active harness", Some(project_label.as_str())).into_any_element());
        elements.push(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(StatusDot::new(health.into()))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(color(base.text))
                        .child(status.label),
                )
                .children(status.model.map(Tag::new))
                .child(
                    div()
                        .text_color(color(theme().tone(health)))
                        .child(status.health.label()),
                )
                .into_any_element(),
        );
        elements.push(
            div()
                .text_size(text::small())
                .text_color(color(base.dim))
                .child(status.detail)
                .into_any_element(),
        );
        elements.push(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    Button::new("usage-project-settings", "Project settings").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            cx.emit(UsageEvent::Settings {
                                project_id: this.project_id.clone(),
                            });
                        }),
                    ),
                )
                .child(
                    Button::new("usage-refresh-harnesses", "Refresh").on_click(
                        cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(UsageEvent::Refresh)),
                    ),
                )
                .into_any_element(),
        );

        elements.push(
            section_head("Harness allowance", Some("Every account")).into_any_element(),
        );
        let installed: Vec<&Harness> = self.harnesses.iter().filter(|h| h.installed).collect();
        if installed.is_empty() {
            elements.push(
                EmptyNote::new("No harness is detected on a connected runtime.").into_any_element(),
            );
            return elements;
        }
        for harness in installed {
            if harness.instances.is_empty() {
                elements.push(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(StatusDot::new(harness_tone(&harness.status).into()))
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
                                        .child("No account is reported for this harness."),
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
                let mut hint = vec![group.allowance_line(harness), group.runtime_note()];
                if let Some(detail) = usage
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|detail| !detail.is_empty())
                {
                    hint.push(detail.to_owned());
                }
                if usage.stale {
                    hint.push(
                        "Showing the last known values; the latest refresh failed.".to_owned(),
                    );
                }
                if let Some(checked) = usage.fetched_at.as_deref() {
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
                let mut lines = vec![
                    div()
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
                        .when_some(usage.plan_label().map(str::to_owned), |el, plan| {
                            el.child(Tag::new(plan))
                        })
                        .when(group.shared(), |el| {
                            el.child(Tag::new(format!("{} runtimes", group.runtimes.len())))
                        })
                        .into_any_element(),
                ];
                lines.push(
                    if meters.is_empty() {
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(
                                usage
                                    .detail
                                    .clone()
                                    .unwrap_or_else(|| "no usage reported".to_owned()),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(14.))
                            .children(meters.into_iter().map(popover_meter))
                            .into_any_element()
                    },
                );
                if usage.stale {
                    lines.push(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.amber))
                            .child("Showing the last known values; the latest refresh failed.")
                            .into_any_element(),
                    );
                }
                if group.needs_sign_in {
                    lines.push(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.amber))
                            .child("Sign-in needed for this account.")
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

    fn render_usage_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let mut elements: Vec<AnyElement> = Vec::new();
        elements.push(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(section_head("Project usage", Some("Recorded per run")))
                .child(div().flex_1())
                .child(
                    Segmented::new("usage-period")
                        .items(UsagePeriod::ALL.iter().map(|period| period.label()))
                        .selected(self.period.index())
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            if let Some(period) = UsagePeriod::ALL.get(*ix) {
                                this.set_period(*period, cx);
                            }
                        })),
                )
                .into_any_element(),
        );

        if self.detail.loading && self.detail.report.is_none() {
            elements.push(EmptyNote::new("Loading recorded usage…").into_any_element());
            return elements;
        }
        if let Some(error) = &self.detail.error {
            elements.push(
                Banner::error(format!("Usage could not be refreshed: {error}")).into_any_element(),
            );
        }
        let Some(report) = self.detail.report.as_ref() else {
            elements.push(
                EmptyNote::new("Usage is unavailable for this period. Retry when the control plane is reachable.")
                    .into_any_element(),
            );
            return elements;
        };

        elements.push(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(usage::meters_line(
                            report.totals.input_tokens,
                            report.totals.output_tokens,
                            report.totals.cost_usd,
                            report.totals.duration_ms,
                        )),
                )
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(format!(
                            "{} run{} · {} measured · {} without reported usage",
                            report.totals.runs,
                            plural(report.totals.runs),
                            report.totals.measured_runs,
                            report.totals.unavailable_runs
                        )),
                )
                .children(usage::missing_note(&report.totals).map(|note| {
                    div()
                        .text_size(text::small())
                        .text_color(color(base.amber))
                        .child(note)
                }))
                .into_any_element(),
        );

        elements.push(
            div()
                .pt(px(4.))
                .child(section_head("By task / run", None))
                .into_any_element(),
        );
        if report.runs.is_empty() {
            elements
                .push(EmptyNote::new("No runs were recorded in this period.").into_any_element());
        } else {
            for run in report.runs.iter().take(50) {
                elements.push(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .py(px(4.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(if run.title.is_empty() {
                                    run.run_id.clone()
                                } else {
                                    run.title.clone()
                                })
                                .child(
                                    div()
                                        .text_size(text::small())
                                        .text_color(color(base.faint))
                                        .child(format!(
                                            "{} · {} · {}",
                                            usage::harness_model_label(
                                                &run.harness,
                                                run.model.as_deref()
                                            ),
                                            run.status,
                                            run.finished_at
                                                .as_deref()
                                                .map(|at| present::relative_time(at, now_seconds()))
                                                .unwrap_or_else(|| "not finished".to_owned())
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(text::small())
                                .text_color(color(if run.source == "unavailable" {
                                    base.amber
                                } else {
                                    base.dim
                                }))
                                .child(match run.source.as_str() {
                                    "unavailable" => "usage unavailable".to_owned(),
                                    _ => usage::meters_line(
                                        run.input_tokens,
                                        run.output_tokens,
                                        run.cost_usd,
                                        run.duration_ms,
                                    ),
                                }),
                        )
                        .into_any_element(),
                );
            }
        }

        elements.push(
            div()
                .pt(px(4.))
                .child(section_head("By harness / model", None))
                .into_any_element(),
        );
        if report.by_harness.is_empty() {
            elements.push(
                EmptyNote::new("No harness has recorded usage in this period.").into_any_element(),
            );
        } else {
            for row in &report.by_harness {
                elements.push(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .py(px(4.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(usage::harness_model_label(
                                    &row.harness,
                                    row.model.as_deref(),
                                ))
                                .child(
                                    div()
                                        .text_size(text::small())
                                        .text_color(color(base.faint))
                                        .child(format!(
                                            "{} run{} · {} without reported usage",
                                            row.runs,
                                            plural(row.runs),
                                            row.unavailable_runs
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(text::small())
                                .text_color(color(base.dim))
                                .child(usage::meters_line(
                                    row.input_tokens,
                                    row.output_tokens,
                                    row.cost_usd,
                                    row.duration_ms,
                                )),
                        )
                        .into_any_element(),
                );
            }
        }

        let updated = report
            .updated_at
            .as_deref()
            .map(|at| present::relative_time(at, now_seconds()))
            .filter(|at| !at.is_empty());
        elements.push(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(4.))
                .text_size(text::small())
                .text_color(color(base.faint))
                .child(match (updated, &self.detail.error) {
                    (Some(at), Some(_)) => format!("Last updated {at} · refresh failed"),
                    (Some(at), None) => format!("Last updated {at}"),
                    (None, Some(_)) => "No reading could be loaded".to_owned(),
                    (None, None) => "No usage recorded yet".to_owned(),
                })
                .into_any_element(),
        );
        elements
    }
}

impl UsagePanel {
    /// The anchored allowance panel, rendered above the combined control.
    pub fn popover(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<[AnyElement; 2]> {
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
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child("Harness & usage"),
                    )
                    .child(hint_text(self.project_label())),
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
            .children(self.render_harness_section(cx))
            .child(div().h(px(1.)).bg(color(base.line)))
            .children(self.render_usage_section(cx));
        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(10.))
            .border_t_1()
            .border_color(color(base.line))
            .when(self.detail.loading, |el| el.child(hint_text("Refreshing…")))
            .child(div().flex_1())
            .child(
                Button::new("usage-retry", "Retry").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.refresh(cx);
                    },
                )),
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
    let allowance = active.allowance(harnesses);
    let (summary, compact, tone, stale, meters) = match &allowance {
        Some(allowance) => (
            allowance.summary.clone(),
            if allowance.meters.is_empty() {
                "no usage reported".to_owned()
            } else {
                String::new()
            },
            allowance.tone,
            allowance.stale,
            allowance.meters.clone(),
        ),
        None if active.adapter.is_none() => (
            "every account".to_owned(),
            "every account".to_owned(),
            Tone::Faint,
            false,
            Vec::new(),
        ),
        None => (
            "usage not reported".to_owned(),
            "usage not reported".to_owned(),
            Tone::Faint,
            false,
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
