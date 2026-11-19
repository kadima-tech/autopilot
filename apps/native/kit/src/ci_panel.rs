//! Live CI for the repository of the work on screen: the header's entry point
//! and the dialog it opens (checks for the default branch and each open
//! change, the CI source, and one run's logs). It reads and renders whatever
//! `GET /api/workstreams/:id/ci` says, so every provider shares this one
//! layout; the wording and rules live in `autopilot_shared::ci`.

use crate::screen;
use crate::WriteStatus;
use autopilot_shared::api::{ApiClient, ApiError};
use autopilot_shared::ci::{self, CiLogs, CiScope, CiView, Display};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    code_block, hint_text, mono, Banner, Button, Dialog, Disclosure, EmptyNote, Field, Pill,
    Select, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    SharedString, Window,
};
use std::collections::BTreeSet;

pub enum CiEvent {
    /// The user asked for Provider connections.
    OpenConnections,
}

impl EventEmitter<CiEvent> for CiPanel {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Checks,
    Source,
    Logs,
}

/// A run's log: loading, the text, or why there is none.
enum Logs {
    Loading,
    Text(CiLogs),
    Denied,
    Failed(String),
}

pub struct CiPanel {
    client: ApiClient,
    workstream_id: String,
    open: bool,
    page: Page,
    /// The last read the server answered. Kept across a failed refresh so it
    /// can be shown as stale, never as live.
    view: Option<CiView>,
    loading: bool,
    refresh_error: Option<String>,
    /// Which read the answer in flight belongs to.
    epoch: u64,
    /// Scopes the user flipped from how they start: the default branch open, changes closed.
    flipped: BTreeSet<usize>,
    provider_ix: usize,
    target: Entity<TextInput>,
    saving: WriteStatus,
    log_heading: String,
    log_url: Option<String>,
    logs: Option<Logs>,
}

impl CiPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        Self {
            client,
            workstream_id: String::new(),
            open: false,
            page: Page::Checks,
            view: None,
            loading: false,
            refresh_error: None,
            epoch: 0,
            flipped: BTreeSet::new(),
            provider_ix: 0,
            target: cx.new(|cx| TextInput::new("group/project", cx)),
            saving: WriteStatus::default(),
            log_heading: String::new(),
            log_url: None,
            logs: None,
        }
    }

    /// Point the panel at a workstream's repository. Other work starts clean
    /// and reads its CI; the same work keeps what it has.
    pub fn show(&mut self, workstream_id: &str, cx: &mut Context<Self>) {
        if self.workstream_id == workstream_id {
            return;
        }
        self.workstream_id = workstream_id.to_owned();
        self.open = false;
        self.page = Page::Checks;
        self.view = None;
        self.refresh_error = None;
        self.flipped.clear();
        self.logs = None;
        self.saving = WriteStatus::default();
        self.refresh(cx);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        self.page = Page::Checks;
        self.refresh(cx);
    }

    /// Read the CI again. The old answer stays on screen, marked stale if the
    /// read fails, and is replaced when a new one arrives.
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
            move |client| client.repository_ci(&id),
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

    fn take(&mut self, view: CiView, cx: &mut Context<Self>) {
        if let Some(ix) = self.provider_index(&view) {
            self.provider_ix = ix;
        }
        if let Some(source) = &view.source {
            self.target.update(cx, |input, cx| input.set_text(source.target.clone(), cx));
        }
        self.view = Some(view);
    }

    fn provider_index(&self, view: &CiView) -> Option<usize> {
        let source = view.source.as_ref()?;
        view.providers.iter().position(|p| p.id == source.provider)
    }

    fn display(&self) -> Display {
        ci::display(self.view.as_ref(), self.loading, self.refresh_error.as_deref())
    }

    /// The default branch's live state for the entry point, or the line that says none is known.
    fn overview(&self) -> (String, u32) {
        let base = theme().base;
        let display = self.display();
        match self.view.as_ref().and_then(|view| ci::overview(view, &display)) {
            Some((text, tone)) => (text, theme().tone(tone)),
            None => (ci::UNAVAILABLE_OVERVIEW.to_owned(), base.dim),
        }
    }

    /// The header's entry point: "Repository CI ● main failed".
    pub fn entry(&self, cx: &mut Context<Self>) -> AnyElement {
        let (text, tone) = self.overview();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                Button::new("repository-ci", "Repository CI")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open(cx))),
            )
            .child(
                div()
                    .id("repository-ci-overview")
                    .text_size(text::small())
                    .text_color(color(tone))
                    .child(text),
            )
            .into_any_element()
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Checks;
        self.saving = WriteStatus::default();
        cx.notify();
    }

    fn open_logs(&mut self, scope: &CiScope, run_id: String, name: &str, cx: &mut Context<Self>) {
        self.page = Page::Logs;
        self.log_heading = format!("{} · {} · {name}", scope.heading(), scope.short_sha());
        self.log_url = None;
        self.logs = Some(Logs::Loading);
        let id = self.workstream_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.ci_logs(&id, &run_id),
            |this, result, _| {
                this.logs = Some(match result {
                    Ok(logs) => {
                        this.log_url = logs.url.clone();
                        Logs::Text(logs)
                    }
                    Err(ApiError::Status { status: 403, .. }) => Logs::Denied,
                    Err(error) => Logs::Failed(error.message()),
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
        let id = self.workstream_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.assign_ci_source(&id, Some((&choice.id, &target))),
            |this, result, cx| {
                this.saving = WriteStatus::default();
                match result {
                    Ok(view) => {
                        this.refresh_error = None;
                        this.take(view, cx);
                        this.page = Page::Checks;
                    }
                    Err(error) => this.saving.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn run_row(
        &self,
        scope_ix: usize,
        scope: &CiScope,
        check_ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let check = &scope.checks[check_ix];
        let status = check.status();
        let open = check.openable().then(|| {
            let (scope, run_id, name) = (scope.clone(), check.run_id.clone().unwrap_or_default(), check.name.clone());
            Button::new(
                SharedString::from(format!("ci-run-{scope_ix}-{check_ix}")),
                "Run & logs",
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open_logs(&scope, run_id.clone(), &name, cx)
            }))
        });
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(4.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(check.name.clone()),
            )
            .child(Pill::new(status.pill(), status.label()))
            .child(
                div()
                    .flex_none()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(check.timing()),
            )
            .children(open)
            .into_any_element()
    }

    fn scope_block(&self, ix: usize, scope: &CiScope, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let status = scope.status();
        let summary = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(scope.heading())
            .child(mono(scope.short_sha().to_owned()))
            .child(
                div()
                    .text_color(color(theme().tone(status.tone())))
                    .child(scope.summary()),
            );
        let open = (ix == 0) != self.flipped.contains(&ix);
        let rows: Vec<AnyElement> = if scope.checks.is_empty() {
            vec![div()
                .py(px(4.))
                .text_color(color(base.dim))
                .child("No checks reported for this commit.")
                .into_any_element()]
        } else {
            (0..scope.checks.len())
                .map(|check_ix| self.run_row(ix, scope, check_ix, cx))
                .collect()
        };
        Disclosure::new(SharedString::from(format!("ci-scope-{ix}")), summary)
            .open(open)
            .on_toggle(cx.listener(move |this, _: &bool, _, cx| {
                if !this.flipped.remove(&ix) {
                    this.flipped.insert(ix);
                }
                cx.notify();
            }))
            .child(div().flex().flex_col().pl(px(16.)).children(rows))
            .into_any_element()
    }

    fn checks_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let display = self.display();
        let view = self.view.as_ref();
        let mut out: Vec<AnyElement> = Vec::new();
        let source = view
            .and_then(|view| view.source.as_ref())
            .map(|source| format!("{} · {}", source.label, source.target))
            .unwrap_or_else(|| "No CI source".to_owned());
        out.push(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .text_size(text::small())
                .text_color(color(base.dim))
                .child(source)
                .child("·")
                .child(ci::freshness(view, &display))
                .into_any_element(),
        );
        match &display {
            Display::Loading => out.push(hint_text("Loading checks for the configured source…").into_any_element()),
            Display::Unconfigured(message) | Display::Denied(message) | Display::Error(message) => {
                out.push(Banner::warning(message.clone()).into_any_element())
            }
            Display::ConnectionRequired(message) => out.push(
                Banner::error(message.clone())
                    .action(
                        Button::new("ci-connections", "Provider connections").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                cx.emit(CiEvent::OpenConnections);
                                this.close(cx);
                            },
                        )),
                    )
                    .into_any_element(),
            ),
            Display::Empty => out.push(EmptyNote::new(ci::EMPTY).into_any_element()),
            Display::Results { stale } => {
                if let Some(view) = view {
                    if *stale {
                        out.push(Banner::error(ci::stale_note(view)).into_any_element());
                    }
                    if let Some(note) = ci::denied_note(view) {
                        out.push(Banner::warning(note).into_any_element());
                    }
                    for (ix, scope) in view.scopes.iter().enumerate() {
                        out.push(self.scope_block(ix, scope, cx));
                    }
                }
            }
        }
        out
    }

    fn source_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let providers = self
            .view
            .as_ref()
            .map(|view| view.providers.clone())
            .unwrap_or_default();
        let repository = self.view.as_ref().map(|v| v.repository.clone()).unwrap_or_default();
        let host = self.view.as_ref().and_then(|v| v.host.clone());
        let ids = providers.clone();
        let mut out: Vec<AnyElement> = vec![hint_text(match host {
            Some(host) => format!("{repository} · {host} repository"),
            None => repository,
        })
        .into_any_element()];
        if providers.is_empty() {
            out.push(Banner::warning("No connected provider reports CI.").into_any_element());
        } else {
            out.push(
                Field::new(
                    "Connected provider",
                    Select::new("ci-provider")
                        .options(providers.iter().map(|p| p.label.clone()))
                        .selected(Some(self.provider_ix))
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            this.provider_ix = *ix;
                            if let Some(choice) = ids.get(*ix) {
                                let target = choice.default_target.clone();
                                this.target.update(cx, |input, cx| input.set_text(target, cx));
                            }
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
            out.push(Field::new("CI target", self.target.clone()).into_any_element());
        }
        out.extend(self.saving.banners());
        out.push(
            div()
                .child(Button::new("ci-source-connections", "Provider connections").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        cx.emit(CiEvent::OpenConnections);
                        this.close(cx);
                    }),
                ))
                .into_any_element(),
        );
        out
    }

    fn logs_body(&self) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = vec![hint_text(self.log_heading.clone()).into_any_element()];
        match &self.logs {
            None | Some(Logs::Loading) => out.push(hint_text("Loading the run's log…").into_any_element()),
            Some(Logs::Denied) => out.push(Banner::warning(ci::LOGS_DENIED).into_any_element()),
            Some(Logs::Failed(error)) => out.push(Banner::error(error.clone()).into_any_element()),
            Some(Logs::Text(logs)) => out.push(
                code_block(if logs.text.trim().is_empty() {
                    "This run has no log output.".to_owned()
                } else {
                    logs.text.clone()
                })
                .into_any_element(),
            ),
        }
        out
    }
}

impl Render for CiPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let (title, body) = match self.page {
            Page::Checks => (ci::TITLE, self.checks_body(cx)),
            Page::Source => (ci::SOURCE_TITLE, self.source_body(cx)),
            Page::Logs => (ci::LOGS_TITLE, self.logs_body()),
        };
        let mut dialog = Dialog::new("repository-ci-dialog", title)
            .wide()
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .text_size(text::body())
                    .children(body),
            );
        match self.page {
            Page::Checks => {
                dialog = dialog
                    .footer(
                        Button::new("ci-source", "CI source").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.page = Page::Source;
                                cx.notify();
                            },
                        )),
                    )
                    .footer(
                        Button::new("ci-refresh", "Refresh")
                            .pending(self.loading)
                            .pending_label("Reading…")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))),
                    )
                    .footer(
                        Button::new("ci-close", "Close")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
                    );
            }
            Page::Source => {
                dialog = dialog
                    .footer(
                        Button::new("ci-source-back", "Cancel")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.back(cx))),
                    )
                    .footer(
                        Button::new("ci-source-save", "Save assignment")
                            .primary()
                            .pending(self.saving.busy)
                            .pending_label("Saving…")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_source(cx))),
                    );
            }
            Page::Logs => {
                if let Some(url) = self.log_url.clone() {
                    dialog = dialog.footer(
                        Button::new("ci-run-open", "Open on provider")
                            .on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| cx.open_url(&url)),
                    );
                }
                dialog = dialog.footer(
                    Button::new("ci-logs-back", "Back to checks")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.back(cx))),
                );
            }
        }
        dialog.into_any_element()
    }
}
