//! The workstream's branch CI: a right-hand inspector, opened from the view
//! strip, that lists the runs of the branch the work builds against and of
//! its change request, and opens any run's full execution log with its jobs,
//! steps and timestamps and the failing step called out. The default branch's
//! CI is never here; it belongs to the project (`crate::project_ci`). It
//! reads `GET /api/workstreams/:id/ci` and `…/ci/runs/:id`, so every provider
//! shares this one layout; the wording and rules live in
//! `autopilot_shared::ci`. Read-only: it re-runs, cancels and merges nothing.

use crate::marks::state_label;
use crate::screen;
use crate::WriteStatus;
use autopilot_shared::api::{ApiClient, ApiError, Workstream};
use autopilot_shared::ci::{self, BranchCiView, CiJob, CiRun, CiRunDetail, CiSummary, Display};
use autopilot_shared::present::{self, glyph, workstream_forge, Forge};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{
    code_frame, hint_text, Banner, Button, Dialog, Disclosure, EmptyNote, Field, Select,
    SelectableList, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    FontWeight, SharedString, Window,
};
use std::collections::BTreeSet;
use std::rc::Rc;

pub enum CiEvent {
    /// The user asked for Provider connections.
    OpenConnections,
    /// A read answered: the workstream's CI in one word, for the header and selector.
    Read(CiSummary),
    /// The inspector closed; focus goes back to what opened it.
    Closed,
}

impl EventEmitter<CiEvent> for CiPanel {}

/// Height of one run in the list: its name and commit over two lines.
const RUN_ROW: f32 = 52.;

/// A run's detail: loading, read, or why it could not be.
enum RunState {
    Loading,
    // Boxed: a run's jobs and logs dwarf the other states.
    Ready(Box<CiRunDetail>),
    Denied,
    Failed(String),
}

/// The workstream the inspector reads: its branch and change request.
#[derive(Default)]
struct Subject {
    id: String,
    branch: String,
    change: Option<i64>,
    forge: Option<Forge>,
}

pub struct CiPanel {
    client: ApiClient,
    subject: Subject,
    open: bool,
    /// The last read the server answered. Kept across a failed refresh so it
    /// can be shown as stale, never as live.
    view: Option<BranchCiView>,
    loading: bool,
    refresh_error: Option<String>,
    /// Which read the answer in flight belongs to.
    epoch: u64,
    /// The run whose log is open.
    selected: Option<String>,
    run: Option<RunState>,
    /// Jobs the user opened or closed from how they start (the failing one open).
    flipped: BTreeSet<usize>,
    runs_focus: FocusHandle,
    /// The CI source dialog.
    source_open: bool,
    provider_ix: usize,
    target: Entity<TextInput>,
    saving: WriteStatus,
}

impl CiPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        Self {
            client,
            subject: Subject::default(),
            open: false,
            view: None,
            loading: false,
            refresh_error: None,
            epoch: 0,
            selected: None,
            run: None,
            flipped: BTreeSet::new(),
            runs_focus: cx.focus_handle(),
            source_open: false,
            provider_ix: 0,
            target: cx.new(|cx| TextInput::new("group/project", cx)),
            saving: WriteStatus::default(),
        }
    }

    /// Point the inspector at a workstream. Other work starts clean (the
    /// inspector stays open or closed, like a tab); the same work keeps what
    /// it has, with its branch and change request brought up to date.
    pub fn show(&mut self, ws: &Workstream, cx: &mut Context<Self>) {
        let same = self.subject.id == ws.id;
        let moved =
            same && (self.subject.branch != ws.branch || self.subject.change != ws.pr_number);
        self.subject = Subject {
            id: ws.id.clone(),
            branch: ws.branch.clone(),
            change: ws.pr_number,
            forge: Some(workstream_forge(ws)),
        };
        if same && !moved {
            return;
        }
        if !same {
            self.view = None;
            self.refresh_error = None;
            self.selected = None;
            self.run = None;
            self.source_open = false;
            self.saving = WriteStatus::default();
        }
        if self.open || moved {
            self.refresh(cx);
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Show a read the caller already has, as if the server had just answered
    /// it, with `run` as the open run's detail (`None` while it loads). A
    /// fixture renders every state through this; nothing is fetched.
    pub fn show_read(
        &mut self,
        ws: &Workstream,
        view: Option<BranchCiView>,
        run: Option<Result<CiRunDetail, ApiError>>,
        cx: &mut Context<Self>,
    ) {
        self.subject = Subject {
            id: ws.id.clone(),
            branch: ws.branch.clone(),
            change: ws.pr_number,
            forge: Some(workstream_forge(ws)),
        };
        self.open = true;
        self.loading = view.is_none();
        self.selected = match &run {
            Some(Ok(detail)) => Some(detail.run.id.clone()),
            _ => view
                .as_ref()
                .and_then(|v| v.runs.first())
                .map(|run| run.id.clone()),
        };
        self.view = view;
        self.run = run.map(|result| match result {
            Ok(detail) => RunState::Ready(Box::new(detail)),
            Err(ApiError::Status { status: 403, .. }) => RunState::Denied,
            Err(error) => RunState::Failed(error.message()),
        });
        cx.notify();
    }

    /// Open as the saved view state left it; the first workstream shown reads its CI.
    pub fn restore(&mut self, open: bool) {
        self.open = open;
    }

    /// Open or close the inspector, as the view strip's CI entry does.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
        } else {
            self.open = true;
            self.refresh(cx);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.emit(CiEvent::Closed);
        cx.notify();
    }

    /// Read the CI again. The old answer stays on screen, marked stale if the
    /// read fails, and is replaced when a new one arrives.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.subject.id.is_empty() {
            return;
        }
        self.epoch += 1;
        let epoch = self.epoch;
        self.loading = true;
        let id = self.subject.id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.branch_ci(&id),
            move |this, result, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(view) => {
                        this.refresh_error = None;
                        this.take(view, cx);
                    }
                    Err(error) => this.refresh_error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn take(&mut self, view: BranchCiView, cx: &mut Context<Self>) {
        if let Some(source) = &view.source {
            if let Some(ix) = view.providers.iter().position(|p| p.id == source.provider) {
                self.provider_ix = ix;
            }
            self.target
                .update(cx, |input, cx| input.set_text(source.target.clone(), cx));
        }
        cx.emit(CiEvent::Read(view.summary(&self.subject.id)));
        // The open run stays open while it is still listed; else the newest opens.
        let keep = self
            .selected
            .as_ref()
            .filter(|id| view.runs.iter().any(|run| &run.id == *id))
            .cloned();
        let first = view.runs.first().map(|run| run.id.clone());
        self.view = Some(view);
        match keep.or(first) {
            Some(id) if Some(&id) != self.selected.as_ref() || self.run.is_none() => {
                self.select(id, cx)
            }
            Some(_) => {}
            None => {
                self.selected = None;
                self.run = None;
            }
        }
    }

    fn select(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.selected = Some(run_id.clone());
        self.run = Some(RunState::Loading);
        self.flipped.clear();
        let id = self.subject.id.clone();
        let wanted = run_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.ci_run(&id, &run_id),
            move |this, result, _| {
                if this.selected.as_deref() != Some(wanted.as_str()) {
                    return;
                }
                this.run = Some(match result {
                    Ok(detail) => RunState::Ready(Box::new(detail)),
                    Err(ApiError::Status { status: 403, .. }) => RunState::Denied,
                    Err(error) => RunState::Failed(error.message()),
                });
            },
        );
        cx.notify();
    }

    fn save_source(&mut self, cx: &mut Context<Self>) {
        if self.saving.busy {
            return;
        }
        let Some(choice) = self
            .view
            .as_ref()
            .and_then(|view| view.providers.get(self.provider_ix))
            .cloned()
        else {
            return;
        };
        let target = self.target.read(cx).text().trim().to_owned();
        self.saving.start();
        self.epoch += 1;
        let id = self.subject.id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.assign_ci_source(&id, Some((&choice.id, &target))),
            |this, result, cx| {
                this.saving = WriteStatus::default();
                match result {
                    Ok(view) => {
                        this.refresh_error = None;
                        this.source_open = false;
                        this.take(view, cx);
                    }
                    Err(error) => this.saving.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn display(&self) -> Display {
        ci::display(
            self.view.as_ref(),
            self.loading,
            self.refresh_error.as_deref(),
            &self.subject.branch,
            present::now_seconds(),
        )
    }

    /// "agent/ci-scope · PR #412 · GitHub Actions · Read 02:21": what is read, from where, and when.
    fn scope_line(&self) -> AnyElement {
        let base = theme().base;
        let mut parts: Vec<String> = Vec::new();
        if let Some(number) = self.subject.change {
            parts.push(
                self.subject
                    .forge
                    .unwrap_or(Forge::Other)
                    .change_ref(number),
            );
        }
        if let Some(source) = self.view.as_ref().and_then(|view| view.source.as_ref()) {
            parts.push(source.label.clone());
        }
        parts.push(ci::freshness(
            self.view.as_ref().and_then(|v| v.verified_at.as_deref()),
        ));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .text_size(text::small())
            .text_color(color(base.dim))
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_color(color(base.text))
                    .child(if self.subject.branch.is_empty() {
                        "No branch yet".to_owned()
                    } else {
                        self.subject.branch.clone()
                    }),
            )
            .children(
                parts
                    .into_iter()
                    .map(|part| div().child(format!("· {part}"))),
            )
            .into_any_element()
    }

    fn source_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("ci-source", "CI source").on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.source_open = true;
                cx.notify();
            },
        ))
    }

    fn connections_button(&self, id: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new(id, "Provider connections").on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.source_open = false;
                cx.emit(CiEvent::OpenConnections);
                cx.notify();
            },
        ))
    }

    /// The run list: name and commit, then status, duration and when it ran.
    fn run_list(&self, runs: &[CiRun], cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let rows: Rc<Vec<CiRun>> = Rc::new(runs.to_vec());
        let ids: Vec<String> = runs.iter().map(|run| run.id.clone()).collect();
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| runs.iter().position(|run| &run.id == id));
        let list = SelectableList::new("ci-runs", runs.len(), move |ix, _, _| {
            let run = &rows[ix];
            let mark = run.mark();
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(run.title()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .text_size(text::small())
                                .text_color(color(base.dim))
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .child(run.short_sha().to_owned()),
                                )
                                .child(format!("· {}", run.origin())),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(3.))
                        .child(state_label(&mark))
                        .child(
                            div()
                                .text_size(text::small())
                                .text_color(color(base.dim))
                                .child(run.timing()),
                        ),
                )
                .into_any_element()
        })
        .row_height(px(RUN_ROW))
        .selected(selected)
        .track_focus(&self.runs_focus)
        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
            if let Some(id) = ids.get(*ix) {
                this.select(id.clone(), cx);
            }
        }));
        div()
            .id("ci-run-list")
            .track_focus(&self.runs_focus)
            .flex_none()
            .h(px(RUN_ROW * runs.len() as f32))
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line))
            .overflow_hidden()
            .bg(color(base.panel))
            .flex()
            .flex_col()
            .child(list)
            .into_any_element()
    }

    /// The selected run's full execution log.
    fn run_log(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let base = theme().base;
        let run = self
            .view
            .as_ref()?
            .runs
            .iter()
            .find(|run| Some(&run.id) == self.selected.as_ref())?
            .clone();
        let mark = run.mark();
        let mut out = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} · Full execution log", run.title())),
                    )
                    .child(state_label(&mark)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .child(run.short_sha().to_owned()),
                    )
                    .child(format!("· {} · {}", run.origin(), run.timing()))
                    .children(run.url.clone().map(|url| {
                        Button::new("ci-run-open", "Open on provider")
                            .accent()
                            .on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                cx.open_url(&url)
                            })
                    })),
            );
        out = match &self.run {
            None | Some(RunState::Loading) => {
                out.child(EmptyNote::new("Loading the run's log…").compact())
            }
            Some(RunState::Denied) => out.child(Banner::warning(ci::LOG_DENIED)),
            Some(RunState::Failed(error)) => out.child(Banner::error(error.clone())),
            Some(RunState::Ready(detail)) if detail.jobs.is_empty() => {
                out.child(EmptyNote::new(ci::NO_JOBS).compact())
            }
            Some(RunState::Ready(detail)) => {
                let first = detail.first_open();
                out.children(detail.jobs.iter().enumerate().map(|(ix, job)| {
                    let open = (ix == first) != self.flipped.contains(&ix);
                    self.job(ix, job, open, cx)
                }))
            }
        };
        Some(out.into_any_element())
    }

    fn job(&self, ix: usize, job: &CiJob, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let mark = job.mark();
        let summary = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_color(color(theme().tone(mark.tone)))
                    .child(mark.glyph),
            )
            .child(job.heading())
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(job.when()),
            );
        let failing = job.failing_step();
        let steps =
            job.steps.iter().enumerate().map(|(step_ix, step)| {
                let mark = step.status().mark(step.conclusion.as_deref());
                let at = step
                    .started_at
                    .as_deref()
                    .map(present::clock_seconds)
                    .unwrap_or_default();
                let is_failing = failing == Some(step_ix);
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(text::small())
                    .when(is_failing, |row| {
                        row.text_color(color(base.red))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(
                        div()
                            .w(px(12.))
                            .text_color(color(theme().tone(mark.tone)))
                            .child(mark.glyph),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(step.name.clone()))
                    .when(is_failing, |row| row.child("Failing step"))
                    .child(div().flex_none().text_color(color(base.faint)).child(
                        if at.is_empty() {
                            mark.label.clone()
                        } else {
                            format!("{} · {at}", mark.label)
                        },
                    ))
            });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(4.))
            .children(steps)
            .child(match (job.log_note(), &job.log) {
                (None, Some(log)) => log_block(ix, log),
                (Some(note), _) => Banner::warning(note).into_any_element(),
                (None, None) => Banner::warning(ci::LOG_MISSING).into_any_element(),
            });
        let mut disclosure = Disclosure::new(SharedString::from(format!("ci-job-{ix}")), summary)
            .open(open)
            .on_toggle(cx.listener(move |this, _: &bool, _, cx| {
                if !this.flipped.remove(&ix) {
                    this.flipped.insert(ix);
                }
                cx.notify();
            }))
            .child(body);
        if job.status() == ci::CheckStatus::Failed {
            disclosure = disclosure.tone(base.red);
        }
        disclosure.into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        match self.display() {
            Display::Loading => out.push(EmptyNote::new(ci::LOADING).into_any_element()),
            Display::Unresolved => out.push(EmptyNote::new(ci::UNRESOLVED).into_any_element()),
            Display::Unconfigured(message) => out.push(
                Banner::neutral(message)
                    .action(self.source_button(cx))
                    .into_any_element(),
            ),
            Display::ConnectionRequired(message) => out.push(
                Banner::warning(message)
                    .action(self.connections_button("ci-connections", cx))
                    .into_any_element(),
            ),
            Display::Denied(message) => out.push(Banner::warning(message).into_any_element()),
            Display::Error(message) => out.push(Banner::error(message).into_any_element()),
            Display::Empty => out.push(EmptyNote::new(ci::EMPTY).into_any_element()),
            Display::Results { stale } => {
                let now = present::now_seconds();
                if stale {
                    let at = self.view.as_ref().and_then(|v| v.verified_at.as_deref());
                    out.push(Banner::warning(ci::stale_note(at, now)).into_any_element());
                }
                if let Some(view) = &self.view {
                    let runs = view.runs.clone();
                    out.push(self.run_list(&runs, cx));
                }
                out.extend(self.run_log(cx));
            }
        }
        out
    }

    fn source_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let providers = self
            .view
            .as_ref()
            .map(|v| v.providers.clone())
            .unwrap_or_default();
        let repository = self
            .view
            .as_ref()
            .map(|v| v.repository.clone())
            .unwrap_or_default();
        let host = self.view.as_ref().and_then(|v| v.host.clone());
        let ids = providers.clone();
        let mut body: Vec<AnyElement> = vec![hint_text(match host {
            Some(host) => format!("{repository} · {host} repository"),
            None => repository,
        })
        .into_any_element()];
        if providers.is_empty() {
            body.push(Banner::warning("No connected provider reports CI.").into_any_element());
        } else {
            body.push(
                Field::new(
                    "Connected provider",
                    Select::new("ci-provider")
                        .options(providers.iter().map(|p| p.label.clone()))
                        .selected(Some(self.provider_ix))
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            this.provider_ix = *ix;
                            if let Some(choice) = ids.get(*ix) {
                                let target = choice.default_target.clone();
                                this.target
                                    .update(cx, |input, cx| input.set_text(target, cx));
                            }
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
            body.push(Field::new("CI target", self.target.clone()).into_any_element());
        }
        body.extend(self.saving.banners());
        body.push(
            div()
                .child(self.connections_button("ci-source-connections", cx))
                .into_any_element(),
        );
        Dialog::new("ci-source-dialog", ci::SOURCE_TITLE)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.source_open = false;
                cx.notify();
            }))
            .child(div().flex().flex_col().gap(px(10.)).children(body))
            .footer(
                Button::new("ci-source-back", "Cancel").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.source_open = false;
                        this.saving = WriteStatus::default();
                        cx.notify();
                    },
                )),
            )
            .footer(
                Button::new("ci-source-save", "Save assignment")
                    .primary()
                    .pending(self.saving.busy)
                    .pending_label("Saving…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_source(cx))),
            )
            .into_any_element()
    }
}

/// A job's log as recorded, a line at a time, with the provider's timestamps
/// and the lines that report the failure called out. A long log shows its end.
fn log_block(job_ix: usize, log: &str) -> AnyElement {
    let base = theme().base;
    let lines = ci::log_lines(log);
    if lines.is_empty() {
        return EmptyNote::new("This job wrote no log output.")
            .compact()
            .into_any_element();
    }
    let skipped = lines.len().saturating_sub(ci::LOG_LINES);
    let rows = lines.into_iter().skip(skipped).map(|line| {
        div()
            .flex()
            .gap(px(10.))
            .px(px(10.))
            .when(line.failing, |row| {
                row.bg(color(base.panel_2)).text_color(color(base.red))
            })
            .child(
                div()
                    .flex_none()
                    .w(px(62.))
                    .text_color(color(base.faint))
                    .child(line.time.unwrap_or_default()),
            )
            .child(div().flex_1().min_w_0().child(if line.failing {
                format!("{} {}", glyph::PROBLEM, line.text)
            } else {
                line.text
            }))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .when(skipped > 0, |el| {
            el.child(hint_text(format!(
                "Showing the last {} lines; {skipped} earlier lines are on the provider.",
                ci::LOG_LINES
            )))
        })
        .child(
            div()
                .id(SharedString::from(format!("ci-log-{job_ix}")))
                .max_h(px(320.))
                .overflow_y_scroll()
                .child(
                    code_frame()
                        .py(px(8.))
                        .text_size(text::small())
                        .children(rows),
                ),
        )
        .into_any_element()
}

impl Render for CiPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let base = theme().base;
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .flex_1()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(ci::TITLE),
            )
            .child(
                Button::new("ci-refresh", "Refresh")
                    .pending(self.loading)
                    .pending_label("Reading…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))),
            )
            .child(self.source_button(cx))
            .child(
                Button::new("ci-close", "Close")
                    .tooltip_text("Close the CI inspector")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            );
        let body = self.body(cx);
        let dialog = self.source_open.then(|| self.source_dialog(cx));
        div()
            .id("ci-inspector")
            .flex_1()
            .min_w(px(320.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .border_l_1()
            .border_color(color(base.line))
            .bg(color(base.bg))
            .text_size(text::body())
            .child(head)
            .child(self.scope_line())
            .children(body)
            .children(dialog)
            .into_any_element()
    }
}
