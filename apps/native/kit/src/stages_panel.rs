//! The workstream's Stages tab: Discovery and Review either side of the
//! implementation. The latest result gets the most space, the earlier stages
//! sit below it and stages still to come after them; any stage opens its log
//! in place, with what it concluded beside any pull request (Discovery's
//! findings and resulting tickets, the review's summary). It reads
//! `GET /api/workstreams/:id/stages`; the wording is the server's and the
//! ordering is `autopilot_shared::stages`. Read-only: it starts nothing.

use crate::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::stages::{
    self, WorkStage, WorkStageKind, WorkStageReport, WorkStages,
};
use autopilot_ui::icons;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, EmptyNote, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Div, EventEmitter, FontWeight,
    SharedString, Window,
};

pub enum StagesEvent {
    /// A resulting ticket was chosen: show it on its own page.
    OpenTicket(String),
}

impl EventEmitter<StagesEvent> for StagesPanel {}

pub struct StagesPanel {
    client: ApiClient,
    workstream_id: String,
    /// The last answer, or why there is none. Kept while a refresh runs.
    read: Option<Result<WorkStages, String>>,
    loading: bool,
    /// Which read the answer in flight belongs to.
    epoch: u64,
    /// The stage whose log is open.
    open: Option<WorkStageKind>,
}

impl StagesPanel {
    pub fn new(client: ApiClient) -> Self {
        Self {
            client,
            workstream_id: String::new(),
            read: None,
            loading: false,
            epoch: 0,
            open: None,
        }
    }

    /// Point the tab at a workstream. Other work starts clean, on the overview.
    pub fn show(&mut self, workstream_id: &str) {
        if self.workstream_id == workstream_id {
            return;
        }
        self.workstream_id = workstream_id.to_owned();
        self.read = None;
        self.loading = false;
        self.epoch += 1;
        self.open = None;
    }

    /// The tab is on screen: read the stages if nothing has been read yet.
    pub fn visit(&mut self, cx: &mut Context<Self>) {
        if self.read.is_none() && !self.loading {
            self.refresh(cx);
        }
    }

    /// Read again; the last answer stays on screen until the new one arrives.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.workstream_id.is_empty() {
            return;
        }
        self.epoch += 1;
        let epoch = self.epoch;
        self.loading = true;
        let id = self.workstream_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.workstream_stages(&id),
            move |this, result, _| {
                if this.epoch != epoch {
                    return;
                }
                this.loading = false;
                this.read = Some(result.map_err(|error| stages::read_problem(&error)));
            },
        );
        cx.notify();
    }

    /// Show stages the caller already has, with `open` as the open log. A
    /// fixture renders every state through this; nothing is fetched.
    pub fn show_read(
        &mut self,
        read: Option<WorkStages>,
        open: Option<WorkStageKind>,
        cx: &mut Context<Self>,
    ) {
        self.workstream_id = read
            .as_ref()
            .map(|read| read.workstream_id.clone())
            .unwrap_or_default();
        self.loading = read.is_none();
        self.read = read.map(Ok);
        self.open = open;
        cx.notify();
    }

    fn set_open(&mut self, open: Option<WorkStageKind>, cx: &mut Context<Self>) {
        self.open = open;
        cx.notify();
    }

    fn open_button(
        &self,
        id: SharedString,
        label: String,
        kind: WorkStageKind,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id, label).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.set_open(Some(kind), cx)
        }))
    }

    fn render_overview(&self, list: &[WorkStage], cx: &mut Context<Self>) -> AnyElement {
        let layout = stages::layout(list);
        let Some(latest) = layout.latest.and_then(|ix| list.get(ix)) else {
            return EmptyNote::new("This work has no stages yet.").into_any_element();
        };
        let group = |label: &str, rows: Vec<AnyElement>| {
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(dim(label))
                    .children(rows)
                    .into_any_element()
            })
        };
        let earlier: Vec<AnyElement> = layout
            .earlier
            .iter()
            .filter_map(|ix| list.get(*ix))
            .map(|stage| self.render_row(stage, cx))
            .collect();
        let next: Vec<AnyElement> = layout
            .next
            .iter()
            .filter_map(|ix| list.get(*ix))
            .map(|stage| self.render_row(stage, cx))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(self.render_latest(latest, cx))
            .children(group("Earlier stages", earlier))
            .children(group("Next", next))
            .into_any_element()
    }

    /// The latest result, given the most space.
    fn render_latest(&self, stage: &WorkStage, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let base = th.base;
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .p(px(16.))
            .rounded(th.radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .child(stage_mark(stage, 32.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(26.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child(stage.headline.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(text::body())
                            .text_color(color(base.dim))
                            .child(state_mark(stage))
                            .child(stages::latest_line(stage)),
                    ),
            )
            .child(self.open_button(
                SharedString::from(format!("stage-latest-{:?}", stage.kind)),
                stages::open_log_label(stage),
                stage.kind,
                cx,
            ))
            .into_any_element()
    }

    /// One earlier or later stage: what it is, what it concluded, where it stands.
    fn render_row(&self, stage: &WorkStage, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let base = th.base;
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(10.))
            .rounded(th.radius())
            .border_1()
            .border_color(color(base.line))
            .child(stage_mark(stage, 24.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .text_size(text::body())
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child(stage.title.clone()),
                    )
                    .when_some(stage.detail.clone(), |el, detail| {
                        el.child(div().truncate().text_color(color(base.dim)).child(detail))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(text::body())
                    .text_color(color(base.dim))
                    .child(state_mark(stage))
                    .child(stage.state_label.clone()),
            )
            .child(self.open_button(
                SharedString::from(format!("stage-row-{:?}", stage.kind)),
                "Open log".to_owned(),
                stage.kind,
                cx,
            ))
            .into_any_element()
    }

    /// A stage's log in place of the overview, its report beneath it.
    fn render_log(&self, stage: &WorkStage, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let entries: Vec<AnyElement> = stage
            .log
            .iter()
            .map(|entry| {
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(48.))
                            .pt(px(2.))
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(stages::entry_time(entry)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(text::body())
                            .text_color(color(base.text))
                            .child(entry.text.clone()),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div().flex().child(
                    Button::new("stages-back", stages::BACK).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| this.set_open(None, cx),
                    )),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(stage_mark(stage, 24.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(text::title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child(stage.headline.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(text::body())
                            .text_color(color(base.dim))
                            .child(state_mark(stage))
                            .child(stage.state_label.clone()),
                    ),
            )
            .when(entries.is_empty(), |el| el.child(dim(stages::EMPTY_LOG)))
            .children(entries)
            .children(
                stage
                    .report
                    .as_ref()
                    .map(|report| self.render_report(report, cx)),
            )
            .into_any_element()
    }

    /// What a stage concluded, set off from the log like the design's card.
    fn render_report(&self, report: &WorkStageReport, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let base = th.base;
        let heading = |label: String| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.text))
                .child(label)
        };
        let sections = report.sections.iter().map(|section| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(heading(section.title.clone()))
                .children(
                    section
                        .items
                        .iter()
                        .map(|item| div().text_color(color(base.text)).child(format!("• {item}"))),
                )
        });
        let tickets: Vec<AnyElement> = report
            .tickets
            .iter()
            .enumerate()
            .map(|(ix, ticket)| match ticket.id.clone() {
                Some(id) => Button::new(
                    SharedString::from(format!("stage-ticket-{ix}")),
                    ticket.title.clone(),
                )
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(StagesEvent::OpenTicket(id.clone()))
                }))
                .into_any_element(),
                None => div()
                    .text_color(color(base.text))
                    .child(format!("• {}", ticket.title))
                    .into_any_element(),
            })
            .collect();
        div()
            .ml(px(56.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(14.))
            .py(px(12.))
            .rounded(th.radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .text_size(text::body())
            .line_height(px(19.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(heading(report.title.clone()))
                    .child(div().text_color(color(base.text)).child(report.summary.clone())),
            )
            .children(sections)
            .when_some(report.tickets_title.clone(), |el, title| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(6.))
                        .child(heading(title))
                        .children(tickets),
                )
            })
            .when_some(report.footnote.clone(), |el, footnote| {
                el.child(div().text_color(color(base.dim)).child(footnote))
            })
            .into_any_element()
    }
}

/// The stage's mark: its icon in a bordered square, tinted by its state.
fn stage_mark(stage: &WorkStage, size: f32) -> Div {
    let th = theme();
    let base = th.base;
    let tint = th.tone(stages::tone(stage.state));
    // Material's search, edit, check and layers, as path data so they draw without
    // the app's asset source (fixtures render them too).
    let icon = match stage.kind {
        WorkStageKind::Discovery => "M15.5 14h-.79l-.28-.27A6.47 6.47 0 0 0 16 9.5 6.5 6.5 0 1 0 9.5 16c1.61 0 3.09-.59 4.23-1.57l.27.28v.79l5 4.99L20.49 19l-4.99-5zm-6 0C7.01 14 5 11.99 5 9.5S7.01 5 9.5 5 14 7.01 14 9.5 11.99 14 9.5 14z",
        WorkStageKind::Implementation => "M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM20.71 7.04a1 1 0 0 0 0-1.41l-2.34-2.34a1 1 0 0 0-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83z",
        WorkStageKind::Review => "M9 16.17 4.83 12l-1.42 1.41L9 19 21 7l-1.41-1.41z",
        WorkStageKind::TechDebt => "M11.99 18.54l-7.37-5.73L3 14.07l9 7 9-7-1.63-1.27-7.38 5.74zM12 16l7.36-5.73L21 9l-9-7-9 7 1.63 1.27L12 16z",
    };
    div()
        .flex_none()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .child(icons::path_icon(icon, size * 0.6, tint))
}

fn state_mark(stage: &WorkStage) -> StatusDot {
    StatusDot::new(stages::tone(stage.state).into()).size(px(8.))
}

fn dim(label: &str) -> Div {
    div()
        .text_size(text::body())
        .text_color(color(theme().base.dim))
        .child(label.to_owned())
}

impl Render for StagesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.read {
            None => EmptyNote::new(stages::LOADING).into_any_element(),
            Some(Err(problem)) => EmptyNote::new(problem.clone()).into_any_element(),
            Some(Ok(read)) => {
                let open = self
                    .open
                    .and_then(|kind| stages::find(&read.stages, kind))
                    .cloned();
                match open {
                    Some(stage) => self.render_log(&stage, cx),
                    None => {
                        let list = read.stages.clone();
                        self.render_overview(&list, cx)
                    }
                }
            }
        };
        screen::tab_body("stages-tab").child(body)
    }
}
