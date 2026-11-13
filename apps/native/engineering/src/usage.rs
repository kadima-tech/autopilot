//! The status bar's harness and usage inspector.
//!
//! One dialog carries both the active harness's health and every detected
//! account's reported allowance (the compact quota list), plus the project's
//! recorded consumption broken down by task/run and harness/model. The status
//! bar and the existing harness rows both open this same inspector, so no
//! entry point loses the detail it used to lead to.

use crate::screen::{self, section_head};
use crate::shell::status_bar::{HarnessSegment, UsageSegment};
use autopilot_shared::api::{ApiClient, Harness, UsageReport};
use autopilot_shared::harness::usage_summary as allowance_summary;
use autopilot_shared::present::{self, now_seconds, plural};
use autopilot_shared::usage::{self, ActiveHarness, HarnessHealth};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, Banner, Button, ChoiceBuilder, Dialog, DotTone, EmptyNote, Segmented, StatusDot, Tag,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, EventEmitter, FocusHandle, Window,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const POLL: Duration = Duration::from_secs(30);
/// A reading older than this is labelled stale even if the API still answers.
const STALE_AFTER_SECONDS: i64 = 90;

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

impl Fetch {
    fn stale(&self) -> bool {
        match self.fetched_at {
            Some(fetched_at) => now_seconds() - fetched_at / 1_000 > STALE_AFTER_SECONDS,
            None => false,
        }
    }
}

pub struct UsagePanel {
    client: ApiClient,
    host_focus: FocusHandle,
    /// The app session's start; the compact bar is scoped to it.
    since_ms: i64,
    project_id: Option<String>,
    project_name: Option<String>,
    harnesses: Vec<Harness>,
    active: ActiveHarness,
    open: bool,
    period: UsagePeriod,
    session: Fetch,
    detail: Fetch,
}

impl UsagePanel {
    pub fn new(client: ApiClient, host_focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut panel = Self {
            client,
            host_focus,
            since_ms: now_ms(),
            project_id: None,
            project_name: None,
            harnesses: Vec::new(),
            active: ActiveHarness::default(),
            open: false,
            period: UsagePeriod::Session,
            session: Fetch::default(),
            detail: Fetch::default(),
        };
        panel.fetch_session(cx);
        // A run finishing elsewhere changes the numbers without a stream
        // message of its own, so the compact summary refreshes on its own.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            let alive = this.update(cx, |this, cx| {
                this.fetch_session(cx);
                if this.open {
                    this.fetch_detail(cx);
                }
                cx.notify();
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
            self.session.report = None;
            self.detail.report = None;
            self.fetch_session(cx);
            if self.open {
                self.fetch_detail(cx);
            }
        } else if harness_changed || active_changed {
            cx.notify();
        }
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        window.focus(&self.host_focus);
        self.fetch_detail(cx);
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        window.focus(&self.host_focus);
        cx.notify();
    }

    /// Close without a window, for a navigation triggered by the dialog.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    /// Re-read both the compact session and the detail's period.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.fetch_session(cx);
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

    fn fetch_session(&mut self, cx: &mut Context<Self>) {
        if self.session.loading {
            return;
        }
        self.session.loading = true;
        self.session.error = None;
        let project = self.project_id.clone();
        let since = self.since_ms;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.usage(project.as_deref(), Some(since), "session"),
            |this, result, _| {
                this.session.loading = false;
                match result {
                    Ok(report) => {
                        this.session.report = Some(report);
                        this.session.fetched_at = Some(now_ms());
                        this.session.error = None;
                    }
                    Err(error) => this.session.error = Some(error.to_string()),
                }
            },
        );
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

    /// The compact status-bar segment for the app session.
    pub fn usage_segment(&self) -> UsageSegment {
        if self.session.report.is_none() {
            return match &self.session.error {
                Some(error) => UsageSegment::unavailable(short(error, 48)),
                None => UsageSegment::loading(),
            };
        }
        let report = self.session.report.as_ref().expect("report checked above");
        let summary = usage::usage_summary(report);
        let stale = self.session.error.is_some() || self.session.stale();
        let measured = usage::token_count(report.totals.input_tokens, report.totals.output_tokens)
            .is_some()
            || report.totals.cost_usd.is_some();
        UsageSegment {
            label: summary,
            tone: if stale {
                DotTone::Warning
            } else if report.totals.runs == 0 {
                DotTone::Idle
            } else if measured {
                DotTone::Live
            } else {
                DotTone::Warning
            },
            stale,
            unavailable: false,
        }
    }

    fn project_label(&self) -> String {
        self.project_name
            .clone()
            .unwrap_or_else(|| "All projects".to_owned())
    }

    fn render_harness_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let status = self.active.status(&self.harnesses);
        let (tone, health_color) = match status.health {
            HarnessHealth::Healthy => (DotTone::Live, theme().base.green),
            HarnessHealth::NeedsAttention => (DotTone::Warning, theme().base.amber),
            HarnessHealth::Unavailable => (DotTone::Error, theme().base.red),
        };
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
                .child(StatusDot::new(tone))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(color(base.text))
                        .child(status.label),
                )
                .children(status.model.map(Tag::new))
                .child(
                    div()
                        .text_color(color(health_color))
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
            section_head("Harness allowance", Some("Every detected account")).into_any_element(),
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
                        .child(StatusDot::new(if harness.status == "ready" {
                            DotTone::Live
                        } else {
                            DotTone::Warning
                        }))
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
            for instance in &harness.instances {
                let usage = &instance.usage;
                let tone = if usage.needs_sign_in() || usage.stale {
                    DotTone::Warning
                } else if usage.status == "ok" {
                    DotTone::Live
                } else if usage.status == "error" {
                    DotTone::Error
                } else {
                    DotTone::Idle
                };
                let mut lines = vec![
                    div().child(instance.name.clone()).into_any_element(),
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(
                            [
                                Some(harness.name.clone()),
                                instance.account.clone(),
                                usage.plan_label().map(str::to_owned),
                            ]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" · "),
                        )
                        .into_any_element(),
                ];
                let allowance = allowance_summary(usage);
                lines.push(
                    div()
                        .text_size(text::small())
                        .text_color(color(if usage.stale { base.amber } else { base.dim }))
                        .child(if allowance.is_empty() {
                            usage
                                .detail
                                .clone()
                                .unwrap_or_else(|| "This harness does not report usage.".to_owned())
                        } else {
                            allowance
                        })
                        .into_any_element(),
                );
                if let (true, Some(detail)) = (!usage.windows.is_empty(), usage.detail.as_ref()) {
                    lines.push(
                        div()
                            .text_size(text::small())
                            .text_color(color(if usage.status == "error" {
                                base.red
                            } else {
                                base.faint
                            }))
                            .child(detail.clone())
                            .into_any_element(),
                    );
                }
                if usage.stale {
                    lines.push(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.amber))
                            .child("Showing the last known values; the latest refresh failed.")
                            .into_any_element(),
                    );
                }
                if let Some(checked) = usage.fetched_at.as_deref() {
                    lines.push(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(format!(
                                "Checked {}",
                                present::relative_time(checked, now_seconds())
                            ))
                            .into_any_element(),
                    );
                }
                if usage.needs_sign_in() {
                    if let Some(command) = autopilot_shared::present::login_command(
                        &harness.id,
                        instance.config_path.as_deref(),
                    ) {
                        lines.push(
                            div()
                                .text_size(text::small())
                                .text_color(color(base.dim))
                                .child(autopilot_ui::mono(command))
                                .into_any_element(),
                        );
                    }
                }
                elements.push(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(div().flex_none().pt(px(5.)).child(StatusDot::new(tone)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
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

impl Render for UsagePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let harness = self.render_harness_section(cx);
        let usage = self.render_usage_section(cx);
        let mut dialog =
            Dialog::new("usage-inspector", "Harness & usage")
                .wide()
                .on_close(cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)))
                .children(harness)
                .child(div().h(px(1.)).bg(color(theme().base.line)))
                .children(usage)
                .footer(Button::new("usage-retry", "Retry").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.fetch_session(cx);
                        this.fetch_detail(cx);
                    },
                )))
                .footer(Button::new("usage-close", "Close").primary().on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)),
                ));
        if self.detail.loading {
            dialog = dialog.footer(hint_text("Refreshing…"));
        }
        div().child(dialog).into_any_element()
    }
}

/// The status bar's harness readout, labelled as every picker labels it.
pub fn harness_segment(harnesses: &[Harness], active: &ActiveHarness) -> HarnessSegment {
    let status = active.status(harnesses);
    HarnessSegment {
        label: status.label,
        model: status.model,
        health: status.health,
        detail: status.detail,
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
                        "{}:{}:{}:{}",
                        instance.id,
                        instance.usage.status,
                        instance.usage.stale as u8,
                        instance.usage.windows.len()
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

fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}
