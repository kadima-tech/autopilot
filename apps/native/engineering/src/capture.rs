//! A rough note from anywhere: the quick-capture dialog (`CaptureWorkspace`),
//! the persistent prompt for notes Autopilot could not place
//! (`CapturePrompt`), the dialog that resolves them (`CaptureResolve`) and the
//! toast for a filed note (`CaptureNotice`). The wording, payloads and status
//! rules are `autopilot_shared::capture`.

use crate::screen;
use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::capture::{self as rules, NoteCapture, Status};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, Banner, Button, Count, CountTone, Dialog, InputEvent, Select, TextInput,
};
use gpui::{
    actions, div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, KeyBinding, SharedString, Subscription, Window,
};
use std::collections::HashMap;
use std::time::Duration;

actions!(capture, [ToggleCapture, CloseCapture]);

const CONTEXT: &str = "Capture";

/// ⌘⇧M from any screen; Escape closes whichever capture dialog is open.
pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-shift-m", ToggleCapture, Some("Engineering")),
        KeyBinding::new("escape", CloseCapture, Some(CONTEXT)),
    ]
}

/// The top bar's Capture button, with the count of notes awaiting a project.
pub fn trigger(
    awaiting: usize,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    Button::new("capture-trigger", "Capture")
        .when(awaiting > 0, |button| {
            button.trailing(Count::new(awaiting).tone(CountTone::Attention))
        })
        .on_click(move |_, window, cx| on_click(window, cx))
}

pub struct CaptureCenter {
    client: ApiClient,
    /// Where focus goes back to when a dialog closes.
    host_focus: FocusHandle,
    focus: FocusHandle,
    captures: Vec<NoteCapture>,
    projects: Vec<(String, String)>,
    open: bool,
    resolve_open: bool,
    notice: Option<NoteCapture>,
    input: Entity<TextInput>,
    saving: bool,
    error: Option<String>,
    choices: HashMap<String, String>,
    busy: Option<String>,
    resolve_error: Option<String>,
    _input: Vec<Subscription>,
}

/// "Open note": show this project's Notes on the Planning screen.
pub struct OpenNotes(pub String);

impl EventEmitter<OpenNotes> for CaptureCenter {}

impl CaptureCenter {
    pub fn new(
        client: ApiClient,
        host_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(rules::PLACEHOLDER, cx)
                .multiline(14)
                .min_rows(6)
                .max_len(rules::MAX_BODY)
        });
        let subscriptions = vec![
            cx.observe(&input, |_, _, cx| cx.notify()),
            cx.subscribe_in(&input, window, |this, _, _: &InputEvent, window, cx| {
                this.submit(window, cx)
            }),
        ];
        Self {
            client,
            host_focus,
            focus: cx.focus_handle(),
            captures: Vec::new(),
            projects: Vec::new(),
            open: false,
            resolve_open: false,
            notice: None,
            input,
            saving: false,
            error: None,
            choices: HashMap::new(),
            busy: None,
            resolve_error: None,
            _input: subscriptions,
        }
    }

    pub fn set_projects(&mut self, projects: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.projects = projects;
        cx.notify();
    }

    pub fn awaiting(&self) -> usize {
        rules::awaiting(&self.captures)
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        screen::fetch(
            &self.client,
            cx,
            |client| rules::list(&client),
            |this, result, _| {
                // A failed read keeps what the stream already delivered.
                if let Ok(captures) = result {
                    this.captures = captures;
                }
            },
        );
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        match message {
            StreamMessage::NoteCapture(capture) => {
                let capture = (**capture).clone();
                if capture.status == Status::Filed {
                    self.show_notice(capture.clone(), cx);
                }
                rules::upsert(&mut self.captures, capture);
                cx.notify();
            }
            StreamMessage::NoteCaptures => self.refresh(cx),
            _ => {}
        }
    }

    /* Quick capture ---------------------------------------------------- */

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(window, cx);
        } else {
            self.open(window, cx);
        }
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.resolve_open = false;
        self.error = None;
        self.input.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.input.focus_handle(cx));
        self.refresh(cx);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        window.focus(&self.host_focus);
        cx.notify();
    }

    fn close_any(&mut self, _: &CloseCapture, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve_open = false;
        self.close(window, cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(payload) = rules::capture_payload(self.input.read(cx).text()) else {
            return;
        };
        self.saving = true;
        self.error = None;
        self.run(
            window,
            cx,
            move |client| {
                Ok(rules::command(
                    &client,
                    "note.capture",
                    payload,
                    rules::CAPTURE_FAILED,
                ))
            },
            |this, result, window, cx| {
                this.saving = false;
                match result {
                    Ok(Ok(capture)) => {
                        if let Some(capture) = capture {
                            rules::upsert(&mut this.captures, capture);
                        }
                        this.input.update(cx, |input, cx| input.clear(cx));
                        if this.open {
                            this.close(window, cx);
                        }
                    }
                    Ok(Err(error)) => this.error = Some(error),
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /* Resolve ---------------------------------------------------------- */

    fn open_resolve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve_open = true;
        self.open = false;
        self.resolve_error = None;
        window.focus(&self.focus);
        self.refresh(cx);
        cx.notify();
    }

    fn close_resolve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve_open = false;
        window.focus(&self.host_focus);
        cx.notify();
    }

    fn resolve(
        &mut self,
        capture_id: String,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let payload = match rules::resolve_payload(&capture_id, &project_id) {
            Ok(payload) => payload,
            Err(error) => {
                self.resolve_error = Some(error.to_owned());
                cx.notify();
                return;
            }
        };
        self.write(
            capture_id,
            "note.capture.resolve",
            payload,
            rules::FILE_FAILED,
            window,
            cx,
        );
    }

    fn retry(&mut self, capture_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let payload = rules::id_payload(&capture_id);
        self.write(
            capture_id,
            "note.capture.retry",
            payload,
            rules::RETRY_FAILED,
            window,
            cx,
        );
    }

    fn write(
        &mut self,
        capture_id: String,
        kind: &'static str,
        payload: serde_json::Value,
        fallback: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(capture_id);
        self.resolve_error = None;
        self.run(
            window,
            cx,
            move |client| Ok(rules::command(&client, kind, payload, fallback)),
            |this, result, window, cx| {
                this.busy = None;
                match result {
                    Ok(Ok(capture)) => {
                        if let Some(capture) = capture {
                            rules::upsert(&mut this.captures, capture);
                        }
                        if this.resolve_open && this.awaiting() == 0 {
                            this.close_resolve(window, cx);
                        }
                    }
                    Ok(Err(error)) => this.resolve_error = Some(error),
                    Err(error) => this.resolve_error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /* Notice ----------------------------------------------------------- */

    fn show_notice(&mut self, capture: NoteCapture, cx: &mut Context<Self>) {
        let id = capture.id.clone();
        self.notice = Some(capture);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(rules::NOTICE_SECS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.notice.as_ref().is_some_and(|n| n.id == id) {
                    this.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        let Some(capture) = self.notice.take() else {
            return;
        };
        let payload = rules::id_payload(&capture.id);
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(rules::command(&client, "note.capture.ack", payload, "")),
            |_, _, _| {},
        );
        cx.notify();
    }

    fn open_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self
            .notice
            .as_ref()
            .and_then(|n| n.note_target())
            .map(|(project, _)| project.to_owned());
        if let Some(project) = project {
            if self.open {
                self.close(window, cx);
            }
            cx.emit(OpenNotes(project));
        }
        self.dismiss_notice(cx);
    }

    /// Like `screen::fetch`, with the window for moving focus afterwards.
    fn run<T: Send + 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
        apply: impl FnOnce(&mut Self, ApiResult<T>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let client = self.client.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { request(client) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                apply(this, result, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /* Rendering -------------------------------------------------------- */

    fn render_quick(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_submit = rules::can_submit(self.input.read(cx).text());
        let error = self.error.clone().map(|error| {
            div()
                .text_size(px(11.5))
                .text_color(color(theme().error.fg))
                .child(error)
        });
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::close_any))
            .child(
                Dialog::new("capture-dialog", rules::TITLE)
                    .width(560.)
                    .on_close(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)),
                    )
                    .child(self.input.clone())
                    .children(error)
                    .footer(
                        div()
                            .flex_1()
                            .text_size(px(10.5))
                            .line_height(px(15.))
                            .text_color(color(theme().base.faint))
                            .child(rules::HINT),
                    )
                    .footer(
                        Button::new("capture-submit", "Capture")
                            .primary()
                            .disabled(!can_submit)
                            .pending(self.saving)
                            .pending_label("Capturing…")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.submit(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_card(&self, capture: &NoteCapture, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let busy = self.busy.as_deref() == Some(capture.id.as_str());
        let choice = self.choices.get(&capture.id).cloned().unwrap_or_default();
        let selected = self.projects.iter().position(|(id, _)| *id == choice);
        let id = capture.id.clone();
        let candidates: Vec<AnyElement> = capture
            .candidates
            .iter()
            .map(|candidate| {
                let (id, project) = (capture.id.clone(), candidate.project_id.clone());
                Button::new(
                    SharedString::from(format!(
                        "capture-candidate-{}-{}",
                        capture.id, candidate.project_id
                    )),
                    candidate.project_name.clone(),
                )
                .disabled(busy)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.resolve(id.clone(), project.clone(), window, cx)
                }))
                .into_any_element()
            })
            .collect();
        let projects = self.projects.clone();
        let pick = id.clone();
        let file = (id.clone(), choice.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .py(px(12.))
            .when(!last, |el| el.border_b_1())
            .border_color(color(base.line_soft))
            .child(
                div()
                    .text_size(text::body())
                    .line_height(px(19.))
                    .child(capture.heading()),
            )
            .children(capture.problem().map(|problem| {
                div()
                    .text_size(px(11.5))
                    .text_color(color(base.dim))
                    .child(problem.to_owned())
            }))
            .children(capture.routing_label().map(|label| {
                div()
                    .text_size(px(10.5))
                    .text_color(color(base.faint))
                    .child(label)
            }))
            .when(!candidates.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .children(candidates),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div().w(px(240.)).child(
                            Select::new(SharedString::from(format!("capture-project-{id}")))
                                .options(projects.iter().map(|(_, name)| name.clone()))
                                .selected(selected)
                                .placeholder(rules::CHOOSE_PLACEHOLDER)
                                .disabled(busy)
                                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                    if let Some((project, _)) = projects.get(*ix) {
                                        this.choices.insert(pick.clone(), project.clone());
                                        cx.notify();
                                    }
                                })),
                        ),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("capture-file-{id}")),
                            "File note",
                        )
                        .primary()
                        .disabled(choice.is_empty())
                        .pending(busy)
                        .pending_label("Filing…")
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.resolve(file.0.clone(), file.1.clone(), window, cx)
                            },
                        )),
                    )
                    .when(capture.status == Status::Failed, |el| {
                        let id = id.clone();
                        el.child(
                            Button::new(SharedString::from(format!("capture-retry-{id}")), "Retry")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.retry(id.clone(), window, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_resolve(&self, cx: &mut Context<Self>) -> AnyElement {
        let waiting: Vec<NoteCapture> = rules::unresolved(&self.captures)
            .into_iter()
            .cloned()
            .collect();
        let error = self.resolve_error.clone().map(|error| {
            Banner::error(error).action(Button::new("capture-resolve-dismiss", "Dismiss").on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.resolve_error = None;
                    cx.notify();
                }),
            ))
        });
        let mut dialog = Dialog::new("capture-resolve", rules::RESOLVE_TITLE)
            .width(680.)
            .on_close(
                cx.listener(|this, _: &ClickEvent, window, cx| this.close_resolve(window, cx)),
            )
            .child(hint_text(rules::RESOLVE_HINT))
            .children(error);
        dialog = if waiting.is_empty() {
            dialog
                .child(
                    div()
                        .text_size(text::control())
                        .text_color(color(theme().base.dim))
                        .child(rules::RESOLVE_EMPTY),
                )
                .footer(Button::new("capture-resolve-close", "Close").on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.close_resolve(window, cx)),
                ))
        } else {
            dialog.child(
                div().flex().flex_col().children(
                    waiting.iter().enumerate().map(|(ix, capture)| {
                        self.render_card(capture, ix + 1 == waiting.len(), cx)
                    }),
                ),
            )
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close_any))
            .child(dialog)
            .into_any_element()
    }

    fn render_prompt(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.open || self.resolve_open {
            return None;
        }
        let prompt = rules::prompt(&self.captures)?;
        let tint = theme().attention;
        let base = theme().base;
        Some(
            toast(tint.bg, tint.border)
                .child(div().flex_none().text_color(color(tint.fg)).child("⚠"))
                .child(toast_body(prompt.title, prompt.body, base.text, base.dim))
                .child(
                    Button::new("capture-prompt-open", rules::PROMPT_ACTION)
                        .primary()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_resolve(window, cx)
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = rules::notice(self.notice.as_ref()?)?;
        let base = theme().base;
        Some(
            toast(base.panel_2, theme().pill("running").border)
                .child(div().flex_none().text_color(color(base.green)).child("✓"))
                .child(toast_body(notice.title, notice.body, base.text, base.dim))
                .child(
                    Button::new("capture-notice-open", notice.action_label)
                        .primary()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_note(window, cx)
                        })),
                )
                .child(
                    div()
                        .id("capture-notice-dismiss")
                        .flex_none()
                        .px(px(4.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(color(base.faint))
                        .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                        .child("✕")
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss_notice(cx)),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn toast(bg: u32, border: u32) -> gpui::Div {
    div()
        .w(px(430.))
        .flex()
        .items_start()
        .gap(px(10.))
        .p(px(12.))
        .rounded(px(9.))
        .border_1()
        .border_color(color(border))
        .bg(color(bg))
}

fn toast_body(title: String, body: String, title_color: u32, body_color: u32) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .text_size(text::control())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(title_color))
                .child(title),
        )
        .child(
            div()
                .text_size(text::small())
                .line_height(px(16.))
                .text_color(color(body_color))
                .child(body),
        )
}

impl Render for CaptureCenter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notice = self.render_notice(cx);
        let prompt = self.render_prompt(cx);
        let dialog = if self.open {
            Some(self.render_quick(cx))
        } else if self.resolve_open {
            Some(self.render_resolve(cx))
        } else {
            None
        };
        // Bottom right above the status bar; the dialogs anchor to the window.
        div()
            .absolute()
            .right(px(16.))
            .bottom(px(40.))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(10.))
            .children(notice)
            .children(prompt)
            .children(dialog)
    }
}
