use autopilot_kit::chart_view::{chart_view, zoomed, ZOOM_STEP};
use autopilot_kit::panel::{empty, panel, prose};
use autopilot_kit::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::stategraph::{
    chart_for, change_text, layout, marks_in, rule_line, run_path, runs_path, sides, RunDetail,
    RunList, RunSummary, Side, StategraphChart,
};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{Button, ChoiceBuilder, Pill, Segmented, Tabs};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Window};

enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

pub struct Models {
    client: ApiClient,
    project: Option<String>,
    runs: Load<Vec<RunSummary>>,
    selected: Option<String>,
    detail: Load<RunDetail>,
    chart: usize,
    side: Side,
    zoom: f32,
    epoch: u64,
}

impl Models {
    pub fn new(client: ApiClient, project: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut models = Self {
            client,
            project: None,
            runs: Load::Idle,
            selected: None,
            detail: Load::Idle,
            chart: 0,
            side: Side::default(),
            zoom: 1.0,
            epoch: 0,
        };
        models.show(project, cx);
        models
    }

    /// A run already read, for a screen that has no control plane to ask.
    pub fn preview(client: ApiClient, run: RunSummary, detail: RunDetail) -> Self {
        Self {
            client,
            project: Some("preview".into()),
            selected: Some(run.id.clone()),
            runs: Load::Ready(vec![run]),
            detail: Load::Ready(detail),
            chart: 0,
            side: Side::default(),
            zoom: 1.0,
            epoch: 0,
        }
    }

    pub fn show(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        if self.project == project {
            return;
        }
        self.project = project;
        self.selected = None;
        self.detail = Load::Idle;
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            self.runs = Load::Idle;
            return;
        };
        self.epoch += 1;
        let epoch = self.epoch;
        self.runs = Load::Loading;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.get_json::<RunList>(&runs_path(&project)),
            move |this, result, cx| {
                if this.epoch != epoch {
                    return;
                }
                match result {
                    Ok(list) => {
                        let first = list.runs.first().map(|run| run.id.clone());
                        this.runs = Load::Ready(list.runs);
                        if this.selected.is_none() {
                            if let Some(first) = first {
                                this.open(first, cx);
                            }
                        }
                    }
                    Err(error) => this.runs = Load::Failed(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn open(&mut self, run: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        self.epoch += 1;
        let epoch = self.epoch;
        self.selected = Some(run.clone());
        self.detail = Load::Loading;
        self.chart = 0;
        self.side = Side::default();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.get_json::<RunDetail>(&run_path(&project, &run)),
            move |this, result, _| {
                if this.epoch != epoch {
                    return;
                }
                this.detail = match result {
                    Ok(detail) => Load::Ready(detail),
                    Err(error) => Load::Failed(error.message()),
                };
            },
        );
        cx.notify();
    }

    fn run_row(&self, run: &RunSummary, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let id = run.id.clone();
        let active = self.selected.as_deref() == Some(run.id.as_str());
        div()
            .id(gpui::SharedString::from(format!("statechart-run-{}", run.id)))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(active, |el| el.bg(color(base.panel_3)))
            .hover(move |el| el.bg(color(base.panel_2)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open(id.clone(), cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(run.title()))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(run.at.clone()),
                    ),
            )
            .child(Pill::new(run.pill(), run.verdict_word()))
            .into_any_element()
    }

    fn rules(&self, chart: &StategraphChart) -> AnyElement {
        let base = theme().base;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(chart.rules.iter().map(|rule| {
                let breaks = rule.head == Some(autopilot_shared::stategraph::RuleOutcome::Breaks);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(if breaks { base.red } else { base.text }))
                            .child(rule_line(rule)),
                    )
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(rule.sentence.clone()),
                    )
                    .children(rule.path.as_ref().map(|path| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .pl(px(10.))
                            .text_size(text::small())
                            .children(path.steps.iter().enumerate().map(|(index, step)| {
                                let line = match &step.step {
                                    Some(what) => format!("{}. {what}: {}", index + 1, step.state),
                                    None => format!("{}. {}", index + 1, step.state),
                                };
                                div().child(line)
                            }))
                            .children(path.forever.clone().map(|text| div().child(text)))
                    }))
                    .into_any_element()
            }))
            .into_any_element()
    }

    fn controls(&mut self, chart: &StategraphChart, cx: &mut Context<Self>) -> AnyElement {
        let offered = sides(chart);
        let selected = offered.iter().position(|side| *side == self.side).unwrap_or(0);
        let picker = (!offered.is_empty()).then(|| {
            let choices = offered.clone();
            Segmented::new("statechart-side")
                .items(offered.iter().map(|side| side.label()))
                .selected(selected)
                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                    this.side = choices.get(*ix).copied().unwrap_or_default();
                    cx.notify();
                }))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(picker)
            .child(div().flex_1())
            .child(
                Button::new("statechart-zoom-out", "\u{2212}").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.zoom = zoomed(this.zoom, -ZOOM_STEP);
                        cx.notify();
                    },
                )),
            )
            .child(
                div()
                    .text_size(text::small())
                    .child(format!("{:.0}%", self.zoom * 100.)),
            )
            .child(
                Button::new("statechart-zoom-in", "+").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.zoom = zoomed(this.zoom, ZOOM_STEP);
                        cx.notify();
                    },
                )),
            )
            .into_any_element()
    }

    fn chart_body(&mut self, chart: &StategraphChart, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let drawn = chart_for(chart, self.side);
        let legend = drawn.map(marks_in).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(chart.title.clone()))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(format!("{} · {}", chart.repository, chart.model_kind)),
                    ),
            )
            .child(self.controls(chart, cx))
            .child(match drawn {
                Some(drawn) => chart_view("statechart-canvas", &layout(drawn), self.zoom)
                    .into_any_element(),
                None => empty("This chart has nothing to draw.").into_any_element(),
            })
            .when(!legend.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(format!(
                            "Marks: {}",
                            legend.into_iter().collect::<Vec<_>>().join(", ")
                        )),
                )
            })
            .when(!chart.rules.is_empty(), |el| el.child(self.rules(chart)))
            .when(!chart.changes.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .font_family(MONO_FONT)
                        .text_size(text::small())
                        .children(chart.changes.iter().map(|line| div().child(change_text(line)))),
                )
            })
            .when(!chart.left_out.is_empty(), |el| {
                el.child(prose(format!("The model leaves out: {}", chart.left_out)))
            })
            .when(!chart.command.is_empty(), |el| {
                el.child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(chart.command.clone()),
                )
            })
            .into_any_element()
    }

    fn detail_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (verdict, charts, summary, problems) = match &self.detail {
            Load::Idle => return empty("Pick a run.").into_any_element(),
            Load::Loading => return empty("Reading the run…").into_any_element(),
            Load::Failed(error) => {
                return empty(format!("Could not read the run: {error}")).into_any_element()
            }
            Load::Ready(detail) => (
                detail.verdict.clone(),
                detail.run.charts.clone(),
                detail.run.summary.clone(),
                detail.run.problems.clone(),
            ),
        };
        let at = self.chart.min(charts.len().saturating_sub(1));
        let titles: Vec<String> = charts.iter().map(|chart| chart.title.clone()).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(verdict))
            .when(!summary.is_empty(), |el| el.child(prose(summary)))
            .children(problems.into_iter().map(|problem| prose(problem)))
            .when(titles.len() > 1, |el| {
                el.child(
                    Tabs::new("statechart-charts")
                        .items(titles)
                        .selected(at)
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            this.chart = *ix;
                            this.side = Side::default();
                            cx.notify();
                        })),
                )
            })
            .children(charts.get(at).map(|chart| self.chart_body(chart, cx)))
            .when(charts.is_empty(), |el| {
                el.child(empty("No chart was drawn in this run."))
            })
            .into_any_element()
    }
}

impl Render for Models {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let refresh = Button::new("statechart-refresh", "Refresh")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx)))
            .into_any_element();
        let list: AnyElement = match &self.runs {
            Load::Idle | Load::Loading => empty("Reading the runs…").into_any_element(),
            Load::Failed(error) => {
                empty(format!("Could not read the runs: {error}")).into_any_element()
            }
            Load::Ready(runs) if runs.is_empty() => empty(
                "No statechart has been drawn for this project. Ask the Project Lead to draw one, or add the Formal statechart node to the project's workflow so every pull request gets one.",
            )
            .into_any_element(),
            Load::Ready(runs) => {
                let runs = runs.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(runs.iter().map(|run| self.run_row(run, cx)))
                    .into_any_element()
            }
        };
        let detail = self.detail_body(cx);
        div()
            .id("statecharts")
            .size_full()
            .overflow_y_scroll()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                panel("Statecharts", None, vec![refresh])
                    .child(prose("How the code moves between states, drawn from a model of it, and for a pull request what it adds, changes or removes and which rule it breaks. A broken rule only warns; it never holds up a ticket or a merge."))
                    .child(list),
            )
            .child(panel("Chart", None, Vec::new()).child(detail))
    }
}
