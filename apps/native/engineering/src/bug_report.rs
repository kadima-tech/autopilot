//! "Report bug" in the status bar (`BugReportButton.tsx`), or "Report" on a
//! failed call in a chat: the window is captured before the dialog opens, so
//! the screenshot shows the screen being reported; the dialog takes a title,
//! a description and the earlier issues the problem still fails after, shows
//! the failing call, the screenshot and the context that will be attached,
//! and files a GitHub issue through `POST /api/bug-reports`. Wording, context
//! and the request are `autopilot_shared::bug_report`.

use autopilot_kit::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::bug_report::{self as rules, Context as Report, Filed};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{
    harness, hint_text, Banner, Button, Checkbox, Dialog, Field, InputEvent, TextInput,
};
use gpui::{
    actions, div, img, prelude::*, px, svg, AnyElement, App, ClickEvent, Context, Entity, FocusHandle,
    Focusable, Image, ImageFormat, KeyBinding, ObjectFit, SharedString, Subscription, Window,
};
use std::sync::Arc;

actions!(bug_report, [CloseBugReport, FileBugReport]);

const CONTEXT: &str = "BugReport";
pub const ICON: &str = "icons/bug.svg";

pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("escape", CloseBugReport, Some(CONTEXT)),
        KeyBinding::new("cmd-enter", FileBugReport, Some(CONTEXT)),
    ]
}

/// The status bar's button.
pub fn trigger(preparing: bool, on_click: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let base = theme().base;
    div()
        .id("bug-report-trigger")
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(5.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(color(base.faint))
        .hover(|el| el.text_color(color(base.text)).bg(color(base.panel_2)))
        .when(!preparing, |el| {
            el.on_click(move |_: &ClickEvent, window, cx| on_click(window, cx))
        })
        .tooltip(autopilot_ui::tooltip(rules::BUTTON_HINT))
        .child(svg().path(ICON).size(px(12.)).text_color(color(base.faint)))
        .child(if preparing {
            rules::BUTTON_BUSY
        } else {
            rules::BUTTON
        })
        .into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Closed,
    Preparing,
    Open,
    /// The dialog is hidden while the window is captured again.
    Capturing,
}

struct Shot {
    png: Vec<u8>,
    image: Arc<Image>,
}

pub struct BugReporter {
    client: ApiClient,
    host_focus: FocusHandle,
    focus: FocusHandle,
    phase: Phase,
    title: Entity<TextInput>,
    description: Entity<TextInput>,
    earlier: Entity<TextInput>,
    report: Option<Report>,
    shot: Option<Shot>,
    include: bool,
    shot_error: Option<String>,
    details: bool,
    busy: bool,
    error: Option<String>,
    filed: Option<Filed>,
    _inputs: Vec<Subscription>,
}

impl BugReporter {
    pub fn new(
        client: ApiClient,
        host_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title =
            cx.new(|cx| TextInput::new(rules::TITLE_PLACEHOLDER, cx).max_len(rules::MAX_TITLE));
        let description = cx.new(|cx| {
            TextInput::new(rules::DESCRIPTION_PLACEHOLDER, cx)
                .multiline(12)
                .min_rows(5)
                .max_len(rules::MAX_DESCRIPTION)
        });
        let earlier = cx.new(|cx| TextInput::new(rules::EARLIER_PLACEHOLDER, cx).max_len(200));
        let inputs = vec![
            cx.observe(&title, |_, _, cx| cx.notify()),
            cx.subscribe_in(&earlier, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Submit { now: true } = event {
                    this.submit(window, cx);
                }
            }),
            cx.subscribe_in(&title, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Submit { now: true } = event {
                    this.submit(window, cx);
                }
            }),
            cx.subscribe_in(
                &description,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Submit { now: true } => this.submit(window, cx),
                    // The web's textarea: Return adds a line.
                    InputEvent::Submit { now: false } => {
                        input.update(cx, |input, cx| input.insert_newline(window, cx))
                    }
                },
            ),
        ];
        Self {
            client,
            host_focus,
            focus: cx.focus_handle(),
            phase: Phase::Closed,
            title,
            description,
            earlier,
            report: None,
            shot: None,
            include: true,
            shot_error: None,
            details: false,
            busy: false,
            error: None,
            filed: None,
            _inputs: inputs,
        }
    }

    pub fn preparing(&self) -> bool {
        self.phase == Phase::Preparing
    }

    /// Capture the window as it is now, then open with `report` once the
    /// control plane's version is known.
    pub fn open(&mut self, report: Report, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase != Phase::Closed {
            return;
        }
        self.phase = Phase::Preparing;
        self.error = None;
        self.filed = None;
        self.details = false;
        cx.notify();
        // The dialog stays closed until the shot is taken, so it is not in it.
        self.take_shot(window, cx, move |this, window, cx| {
            screen::fetch_in(
                &this.client,
                window,
                cx,
                |client| rules::version(&client),
                move |this, version, window, cx| {
                    let mut report = report;
                    if let Ok(version) = version {
                        report.app.commit = version.sha.chars().take(64).collect();
                        report.app.branch = version.branch.chars().take(300).collect();
                        report.app.started_at = version.started_at.chars().take(40).collect();
                    }
                    if let Some(call) = &report.failing_call {
                        if this.title.read(cx).text().trim().is_empty() {
                            let title = rules::failing_call_title(call);
                            this.title.update(cx, |input, cx| input.set_text(title, cx));
                        }
                    }
                    this.report = Some(report);
                    this.phase = Phase::Open;
                    window.focus(&this.title.focus_handle(cx));
                },
            );
        });
    }

    /// Capture the window as it is drawn now, then run `then`.
    fn take_shot(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let shot = harness::capture_png(rules::MAX_SCREENSHOT_BYTES * 9 / 10, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let shot = shot.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match shot {
                    Ok(png) => {
                        let image = Arc::new(Image::from_bytes(ImageFormat::Png, png.clone()));
                        this.shot = Some(Shot { png, image });
                        this.include = true;
                        this.shot_error = None;
                    }
                    Err(error) => {
                        this.shot = None;
                        this.shot_error = Some(error);
                    }
                }
                then(this, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Hide the dialog, then capture the window again.
    fn retake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.phase = Phase::Capturing;
        cx.notify();
        self.take_shot(window, cx, |this, _, _| this.phase = Phase::Open);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || matches!(self.phase, Phase::Closed | Phase::Preparing) {
            return;
        }
        self.phase = Phase::Closed;
        if self.filed.take().is_some() {
            self.title.update(cx, |input, cx| input.clear(cx));
            self.description.update(cx, |input, cx| input.clear(cx));
            self.earlier.update(cx, |input, cx| input.clear(cx));
            self.shot = None;
        }
        window.focus(&self.host_focus);
        cx.notify();
    }

    fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).text().to_owned();
        let Some(report) = self.report.as_ref() else {
            return;
        };
        if self.busy || self.filed.is_some() || !rules::can_submit(&title) {
            return;
        }
        let png = self
            .shot
            .as_ref()
            .filter(|_| self.include)
            .map(|shot| shot.png.as_slice());
        let earlier = rules::issue_numbers(self.earlier.read(cx).text());
        let body = rules::request_body(
            &title,
            self.description.read(cx).text(),
            report,
            png,
            &earlier,
        );
        self.busy = true;
        self.error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| rules::submit(&client, body),
            |this, outcome, _| {
                this.busy = false;
                match outcome {
                    Ok(filed) => this.filed = Some(filed),
                    Err(error) => this.error = Some(error.to_string()),
                }
            },
        );
    }

    fn on_close(&mut self, _: &CloseBugReport, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn on_file(&mut self, _: &FileBugReport, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(window, cx);
    }

    fn render_form(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let sends = self.include && self.shot.is_some();
        let shot_row =
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Checkbox::new("bug-report-include", "Include screenshot")
                                .checked(sends)
                                .disabled(self.shot.is_none())
                                .on_toggle(cx.listener(|this, checked: &bool, _, cx| {
                                    this.include = *checked;
                                    cx.notify();
                                })),
                        )
                        .children(
                            self.shot
                                .as_ref()
                                .map(|shot| hint_text(rules::format_bytes(shot.png.len()))),
                        ),
                )
                .child(Button::new("bug-report-retake", "Retake").on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.retake(window, cx)),
                ));
        let preview = match &self.shot {
            Some(shot) => div()
                .rounded(px(6.))
                .border_1()
                .border_color(color(base.line))
                .overflow_hidden()
                .when(!sends, |el| el.opacity(0.35))
                .child(
                    img(shot.image.clone())
                        .w_full()
                        .max_h(px(260.))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            None => hint_text(match &self.shot_error {
                Some(error) => format!("No screenshot: {error}"),
                None => "Screenshots are not available here.".to_owned(),
            })
            .into_any_element(),
        };
        let summary = self.report.as_ref().map(rules::summary).unwrap_or_default();
        let details = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .id("bug-report-details")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.details = !this.details;
                        cx.notify();
                    }))
                    .child(if self.details { "▾" } else { "▸" })
                    .child("Context that will be attached")
                    .child(hint_text(summary)),
            )
            .when(self.details, |el| {
                let json = self
                    .report
                    .as_ref()
                    .and_then(|report| serde_json::to_string_pretty(report).ok())
                    .unwrap_or_default();
                el.child(code_block("bug-report-context", json))
            });
        let failing = self
            .report
            .as_ref()
            .and_then(|report| report.failing_call.as_ref())
            .map(|call| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(rules::failing_call_line(call)),
                    )
                    .child(code_block("bug-report-failing-call", call.error.clone()))
                    .into_any_element()
            });
        let mut body = vec![
            Field::new("Title", self.title.clone()).into_any_element(),
            Field::new("Description", self.description.clone()).into_any_element(),
            Field::new(rules::EARLIER_LABEL, self.earlier.clone()).into_any_element(),
        ];
        body.extend(failing);
        body.extend([
            shot_row.into_any_element(),
            preview,
            details.into_any_element(),
        ]);
        if let Some(error) = &self.error {
            body.push(Banner::error(error.clone()).into_any_element());
        }
        body
    }

    fn render_filed(&self, filed: &Filed, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let mut body = Vec::new();
        match &filed.issue {
            Some(issue) => {
                let url = issue.url.clone();
                body.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_color(color(base.text))
                        .child(div().text_color(color(base.green)).child("✓"))
                        .child("Filed as")
                        .child(
                            div()
                                .id("bug-report-issue")
                                .cursor_pointer()
                                .text_color(color(base.accent))
                                .hover(|el| el.underline())
                                .on_click(
                                    cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url)),
                                )
                                .child(format!("issue #{}", issue.number)),
                        )
                        .child(". Thank you.")
                        .into_any_element(),
                );
            }
            None => body.push(Banner::neutral(rules::DRY_RUN).into_any_element()),
        }
        if let Some(line) = rules::earlier_line(&filed.earlier) {
            body.push(hint_text(line).into_any_element());
        }
        for warning in &filed.warnings {
            body.push(hint_text(warning.clone()).into_any_element());
        }
        if filed.dry_run {
            body.push(code_block("bug-report-body", filed.body.clone()).into_any_element());
        }
        body
    }
}

fn code_block(id: &'static str, content: String) -> impl IntoElement {
    let base = theme().base;
    div()
        .id(id)
        .max_h(px(220.))
        .overflow_y_scroll()
        .p(px(10.))
        .rounded(px(6.))
        .bg(color(base.bg))
        .border_1()
        .border_color(color(base.line_soft))
        .font_family(MONO_FONT)
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(color(base.dim))
        .whitespace_normal()
        .child(SharedString::from(content))
}

impl Focusable for BugReporter {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BugReporter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.phase != Phase::Open {
            return div().into_any_element();
        }
        let can_submit = rules::can_submit(self.title.read(cx).text());
        let mut dialog = Dialog::new("bug-report", rules::TITLE)
            .wide()
            .on_close(cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)));
        match self.filed.clone() {
            Some(filed) => {
                dialog = dialog.children(self.render_filed(&filed, cx)).footer(
                    Button::new("bug-report-done", "Done").primary().on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)),
                    ),
                );
            }
            None => {
                dialog = dialog
                    .children(self.render_form(cx))
                    .footer(div().flex_1().child(hint_text(rules::FOOT_HINT)))
                    .footer(
                        Button::new("bug-report-cancel", "Cancel")
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close(window, cx)
                            })),
                    )
                    .footer(
                        Button::new("bug-report-file", "File bug")
                            .primary()
                            .disabled(!can_submit)
                            .pending(self.busy)
                            .pending_label("Filing…")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.submit(window, cx)
                            })),
                    );
            }
        }
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_file))
            .child(dialog)
            .into_any_element()
    }
}
