//! The integrated terminal: real shells in the Engineering view (in the
//! selected workstream's checkout) and the Planning view (in each
//! repository's main-branch checkout), several at once.
//!
//! The control plane owns the shell processes; this panel follows each one's
//! output into a terminal emulator (`autopilot_shared::terminal`), draws its
//! screen and sends the keys, pastes and resizes back. Every shell the panel
//! opens or adopts is closed when the app quits or the panel is dropped, so
//! none outlives the app.

use autopilot_shared::api::ApiClient;
use autopilot_shared::terminal::{
    encode_key, encode_paste, exit_note, follow, grid_for, Frame, KeyPress, Outgoing, Paint,
    Run, Screen, TerminalInfo, TerminalScope, TerminalStream, TerminalUpdate, Writer,
};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{Banner, Button, EmptyNote, Segmented};
use autopilot_ui::choice::ChoiceBuilder;
use gpui::{
    canvas, div, font, prelude::*, px, AnyElement, ClickEvent, ClipboardItem, Context, FocusHandle,
    FontStyle, FontWeight, HighlightStyle, Hsla, KeyBinding, KeyDownEvent, NoAction,     ScrollWheelEvent, SharedString, StyledText, Task, UnderlineStyle, Window,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

/// The key context of a focused terminal.
pub const CONTEXT: &str = "Terminal";

/// The keys the app binds that a shell needs for itself. Bound in the
/// terminal's context so they reach the shell instead of the app.
pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", NoAction {}, Some(CONTEXT))]
}

const FONT_SIZE: f32 = 12.;
const LINE_HEIGHT: f32 = 16.;
/// The screen's inner padding on each side, border included.
const PADDING: f32 = 7.;
/// The grid a shell opens at before the panel has been drawn.
const FIRST_GRID: (u16, u16) = (100, 30);

struct Session {
    scope: TerminalScope,
    info: TerminalInfo,
    screen: Screen,
    writer: Writer,
    /// `Some` once the shell has ended, with its exit code.
    ended: Option<Option<i64>>,
    /// The output stream dropped and is being retried.
    reconnecting: Option<String>,
    /// `None` for a fixture, which has no shell behind it.
    _stream: Option<TerminalStream>,
    _task: Task<()>,
}

pub struct TerminalPanel {
    client: ApiClient,
    /// The places a shell can open, with their labels: one for a
    /// workstream, one per repository in Planning.
    scopes: Vec<(TerminalScope, String)>,
    scope: usize,
    sessions: Vec<Session>,
    /// The session on show (by id); the first of the scope's when unset.
    active: Option<String>,
    /// Scopes whose existing shells have been looked up.
    listed: HashSet<TerminalScope>,
    opening: bool,
    error: Option<String>,
    focus: FocusHandle,
    want_focus: bool,
    /// The drawing area's size in pixels, as last painted.
    viewport: Rc<Cell<(f32, f32)>>,
    /// The width of one character cell, measured while drawing.
    cell_width: f32,
}

impl TerminalPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        // Closing happens on the way out, before the process ends.
        cx.on_app_quit(|this, _| {
            this.close_all(true);
            async {}
        })
        .detach();
        Self {
            client,
            scopes: Vec::new(),
            scope: 0,
            sessions: Vec::new(),
            active: None,
            listed: HashSet::new(),
            opening: false,
            error: None,
            focus: cx.focus_handle(),
            want_focus: false,
            viewport: Rc::default(),
            cell_width: 7.2,
        }
    }

    /// Point the panel at the places a shell can open. The shells already
    /// open keep running; the ones of these scopes are shown.
    pub fn show(&mut self, scopes: Vec<(TerminalScope, String)>, cx: &mut Context<Self>) {
        if self.scopes == scopes {
            return;
        }
        let current = self.scopes.get(self.scope).map(|(scope, _)| scope.clone());
        self.scope = current
            .and_then(|current| scopes.iter().position(|(scope, _)| *scope == current))
            .unwrap_or(0);
        self.scopes = scopes;
        self.error = None;
        if let Some((scope, _)) = self.scopes.get(self.scope).cloned() {
            self.adopt_existing(scope, cx);
        }
        cx.notify();
    }

    /// Show shells with their screens as given, without a control plane
    /// behind them, for a fixture rendering of the panel.
    pub fn show_fixture(
        &mut self,
        scopes: Vec<(TerminalScope, String)>,
        sessions: Vec<(TerminalScope, TerminalInfo, Screen)>,
        cx: &mut Context<Self>,
    ) {
        self.listed.extend(scopes.iter().map(|(scope, _)| scope.clone()));
        self.scopes = scopes;
        self.scope = 0;
        self.sessions = sessions
            .into_iter()
            .map(|(scope, info, screen)| Session {
                writer: Writer::start(&self.client, &info.id),
                scope,
                info,
                screen,
                ended: None,
                reconnecting: None,
                _stream: None,
                _task: Task::ready(()),
            })
            .collect();
        self.active = None;
        cx.notify();
    }

    fn scope_now(&self) -> Option<&TerminalScope> {
        self.scopes.get(self.scope).map(|(scope, _)| scope)
    }

    fn visible(&self) -> Vec<usize> {
        let Some(scope) = self.scope_now() else {
            return Vec::new();
        };
        (0..self.sessions.len())
            .filter(|ix| &self.sessions[*ix].scope == scope)
            .collect()
    }

    /// The session on show: the chosen one while it is in this scope.
    fn current(&self) -> Option<usize> {
        let visible = self.visible();
        visible
            .iter()
            .copied()
            .find(|ix| Some(&self.sessions[*ix].info.id) == self.active.as_ref())
            .or_else(|| visible.first().copied())
    }

    fn grid(&self) -> (u16, u16) {
        let (width, height) = self.viewport.get();
        if width <= 0.0 || height <= 0.0 {
            return FIRST_GRID;
        }
        grid_for(width - 2.0 * PADDING, height - 2.0 * PADDING, self.cell_width, LINE_HEIGHT)
    }

    /// Shells that are still open on the control plane in `scope` (from an
    /// earlier run of the app) join the panel, so none is left behind.
    fn adopt_existing(&mut self, scope: TerminalScope, cx: &mut Context<Self>) {
        if !self.listed.insert(scope.clone()) {
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let listed = {
                let scope = scope.clone();
                cx.background_executor()
                    .spawn(async move { client.terminals(&scope) })
                    .await
            };
            let _ = this.update(cx, |this, cx| {
                for info in listed.unwrap_or_default() {
                    if !info.exited() && !this.sessions.iter().any(|s| s.info.id == info.id) {
                        this.attach(scope.clone(), info, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.scope_now().cloned() else {
            return;
        };
        if self.opening {
            return;
        }
        self.opening = true;
        self.error = None;
        let (cols, rows) = self.grid();
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let opened = {
                let scope = scope.clone();
                cx.background_executor()
                    .spawn(async move { client.open_terminal(&scope, cols, rows) })
                    .await
            };
            let _ = this.update(cx, |this, cx| {
                this.opening = false;
                match opened {
                    Ok(info) => {
                        this.active = Some(info.id.clone());
                        this.want_focus = true;
                        this.attach(scope, info, cx);
                    }
                    Err(error) => {
                        this.error = Some(format!("Could not open a terminal: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Follow a shell: its output feeds a screen, its input goes back in order.
    fn attach(&mut self, scope: TerminalScope, info: TerminalInfo, cx: &mut Context<Self>) {
        let (sender, receiver) = async_channel::unbounded::<TerminalUpdate>();
        let id = info.id.clone();
        let stream = follow(&self.client, &id, move |update| {
            let _ = sender.send_blocking(update);
        });
        let writer = Writer::start(&self.client, &id);
        let (cols, rows) = (info.cols.clamp(20, 400) as u16, info.rows.clamp(6, 200) as u16);
        let followed = id.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = receiver.recv().await {
                // Everything that arrived while the screen was busy is one redraw.
                let mut batch = vec![first];
                while let Ok(more) = receiver.try_recv() {
                    batch.push(more);
                }
                let alive = this
                    .update(cx, |this, cx| {
                        for update in batch {
                            this.apply(&followed, update);
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        self.sessions.push(Session {
            scope,
            info,
            screen: Screen::new(cols, rows),
            writer,
            ended: None,
            reconnecting: None,
            _stream: Some(stream),
            _task: task,
        });
        if self.active.is_none() {
            self.active = Some(id);
        }
    }

    fn apply(&mut self, id: &str, update: TerminalUpdate) {
        let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == id) else {
            return;
        };
        match update {
            TerminalUpdate::Snapshot { data, info } => {
                // A reconnect replays the scrollback onto a fresh screen.
                let (cols, rows) = session.screen.size();
                session.screen = Screen::new(cols, rows);
                session.screen.feed(&data);
                session.reconnecting = None;
                if info.exited() {
                    session.ended = Some(info.exit_code);
                }
                session.info = info;
            }
            TerminalUpdate::Output(data) => session.screen.feed(&data),
            TerminalUpdate::Exit(code) => session.ended = Some(code),
            TerminalUpdate::Lost(why) => session.reconnecting = Some(why),
        }
    }

    /// Fit the shell on show to the area it is drawn in.
    fn fit(&mut self) {
        let (cols, rows) = self.grid();
        let Some(ix) = self.current() else { return };
        let session = &mut self.sessions[ix];
        if session.ended.is_none() && session.screen.resize(cols, rows) {
            session.writer.send(Outgoing::Resize(cols, rows));
        }
    }

    fn close(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.sessions.iter().position(|s| s.info.id == id) else {
            return;
        };
        let session = self.sessions.remove(ix);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        terminal_close(&self.client, vec![session.info.id.clone()], false);
        self.want_focus = true;
        cx.notify();
    }

    /// End every shell this panel follows, so none outlives the app. `wait`
    /// holds the caller until the control plane has answered.
    fn close_all(&mut self, wait: bool) {
        let ids = self.sessions.drain(..).map(|s| s.info.id.clone()).collect();
        terminal_close(&self.client, ids, wait);
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        let Some(ix) = self.current() else { return };
        if modifiers.platform {
            // Command-V pastes; every other command shortcut is the app's.
            if keystroke.key == "v" {
                if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let session = &mut self.sessions[ix];
                    if session.ended.is_none() {
                        let data = encode_paste(&pasted, session.screen.bracketed_paste());
                        session.screen.scroll_to_live();
                        session.writer.send(Outgoing::Input(data));
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            } else if keystroke.key == "c" {
                // There is no selection to copy yet; copy what the screen shows.
                let shown = self.sessions[ix].screen.text();
                cx.write_to_clipboard(ClipboardItem::new_string(shown));
                cx.stop_propagation();
            }
            return;
        }
        let session = &mut self.sessions[ix];
        if session.ended.is_some() {
            return;
        }
        let press = KeyPress {
            key: &keystroke.key,
            text: keystroke.key_char.as_deref(),
            control: modifiers.control,
            alt: modifiers.alt,
            shift: modifiers.shift,
            platform: false,
        };
        if let Some(data) = encode_key(&press, session.screen.application_cursor()) {
            session.screen.scroll_to_live();
            session.writer.send(Outgoing::Input(data));
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let Some(ix) = self.current() else { return };
        let lines = f32::from(event.delta.pixel_delta(px(LINE_HEIGHT)).y) / LINE_HEIGHT;
        let lines = lines.round() as isize;
        if lines != 0 {
            self.sessions[ix].screen.scroll(lines);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let current = self.current();
        let tabs = self.visible().into_iter().map(|ix| {
            let session = &self.sessions[ix];
            let id = session.info.id.clone();
            let closing = id.clone();
            let selected = current == Some(ix);
            div()
                .id(SharedString::from(format!("terminal-tab-{id}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .pl(px(10.))
                .pr(px(4.))
                .py(px(3.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(text::mono())
                .when(selected, |el| {
                    el.bg(color(base.panel_3)).text_color(color(base.text))
                })
                .when(!selected, |el| {
                    el.text_color(color(base.dim))
                        .hover(move |el| el.text_color(color(base.text)))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.active = Some(id.clone());
                    this.want_focus = true;
                    cx.notify();
                }))
                .child(if session.ended.is_some() {
                    format!("{} (ended)", session.info.name)
                } else {
                    session.info.name.clone()
                })
                .child(
                    div()
                        .id(SharedString::from(format!("terminal-close-{closing}")))
                        .px(px(5.))
                        .rounded(px(3.))
                        .text_color(color(base.faint))
                        .hover(move |el| el.bg(color(base.line)).text_color(color(base.text)))
                        .child("×")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.close(&closing, cx);
                        })),
                )
        });
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .children(tabs)
            .child(
                Button::new("terminal-new", "New terminal")
                    .pending(self.opening)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open(cx))),
            )
            .into_any_element()
    }

    fn render_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let weak = cx.entity().downgrade();
        let viewport = self.viewport.clone();
        // The drawing area reports its size, and the shell is resized to fit.
        let measure = canvas(
            move |bounds, _, cx| {
                let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                if viewport.get() != size {
                    viewport.set(size);
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();

        let Some(ix) = self.current() else {
            return div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(measure)
                .child(EmptyNote::new(
                    "No terminal open here. Open one to work in this checkout.",
                ))
                .into_any_element();
        };
        self.cell_width = measure_cell_width(window);
        self.fit();
        let session = &self.sessions[ix];
        let frame = session.screen.frame();
        let rows: Vec<AnyElement> = frame.rows.iter().map(|runs| row(runs)).collect();
        let note = match (&session.ended, &session.reconnecting) {
            (Some(code), _) => Some(format!(
                "{} Close this tab or open a new terminal.",
                exit_note(*code)
            )),
            (None, Some(why)) => Some(format!("Reconnecting to the shell… ({why})")),
            _ => None,
        };
        let history = scroll_note(&frame);
        let focused = self.focus.is_focused(window);
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(measure)
            .child(
                div()
                    .id("terminal-screen")
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    .p(px(PADDING - 1.))
                    .bg(color(base.bg))
                    .border_1()
                    .border_color(color(if focused { base.accent_dim } else { base.line }))
                    .rounded(theme().radius())
                    .font_family(MONO_FONT)
                    .text_size(px(FONT_SIZE))
                    .line_height(px(LINE_HEIGHT))
                    .text_color(color(base.text))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, window, _| window.focus(&this.focus)),
                    )
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        this.on_key(event, cx)
                    }))
                    .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                        this.on_scroll(event, cx)
                    }))
                    .children(rows)
                    .when_some(history, |el, label| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(6.))
                                .right(px(10.))
                                .px(px(6.))
                                .rounded(px(4.))
                                .bg(color(base.panel_3))
                                .text_color(color(base.dim))
                                .text_size(text::small())
                                .child(label),
                        )
                    }),
            )
            .when_some(note, |el, note| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(10.))
                        .left(px(14.))
                        .right(px(14.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(4.))
                        .bg(color(base.panel_3))
                        .text_color(color(base.dim))
                        .text_size(text::small())
                        .child(note),
                )
            })
            .into_any_element()
    }
}

fn measure_cell_width(window: &Window) -> f32 {
    let system = window.text_system();
    let id = system.resolve_font(&font(MONO_FONT));
    system
        .advance(id, px(FONT_SIZE), 'm')
        .map(|size| f32::from(size.width))
        .unwrap_or(7.2)
}

fn scroll_note(frame: &Frame) -> Option<String> {
    (frame.scrolled > 0).then(|| {
        format!(
            "{} of {} lines back — type to return",
            frame.scrolled, frame.history
        )
    })
}

fn paint(paint: Paint, default: u32) -> Hsla {
    match paint {
        Paint::Default => color(default).into(),
        Paint::Rgb(r, g, b) => color(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)).into(),
    }
}

/// One screen row: its runs as one line of text, styled by highlights, so
/// the monospace grid stays aligned.
fn row(runs: &[Run]) -> AnyElement {
    let base = theme().base;
    let mut line = String::new();
    let mut highlights = Vec::with_capacity(runs.len());
    for run in runs {
        let start = line.len();
        line.push_str(&run.text);
        let (fg, bg) = if run.inverse {
            (
                paint(run.bg, base.bg),
                Some(paint(run.fg, base.text)),
            )
        } else {
            (
                paint(run.fg, base.text),
                (run.bg != Paint::Default).then(|| paint(run.bg, base.bg)),
            )
        };
        highlights.push((
            start..line.len(),
            HighlightStyle {
                color: Some(fg),
                background_color: bg,
                font_weight: run.bold.then_some(FontWeight::BOLD),
                font_style: run.italic.then_some(FontStyle::Italic),
                underline: run.underline.then_some(UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
    }
    div()
        .h(px(LINE_HEIGHT))
        .flex_none()
        .whitespace_nowrap()
        .child(StyledText::new(line).with_highlights(highlights))
        .into_any_element()
}

/// Ask the control plane to end `ids`, on threads of their own; `wait` holds
/// the caller until each has answered.
fn terminal_close(client: &ApiClient, ids: Vec<String>, wait: bool) {
    let threads: Vec<_> = ids
        .into_iter()
        .filter_map(|id| {
            let client = client.clone();
            std::thread::Builder::new()
                .name("autopilot-terminal-close".to_owned())
                .spawn(move || {
                    let _ = client.close_terminal(&id);
                })
                .ok()
        })
        .collect();
    if wait {
        for thread in threads {
            let _ = thread.join();
        }
    }
}

impl Drop for TerminalPanel {
    fn drop(&mut self) {
        self.close_all(false);
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.want_focus) {
            window.focus(&self.focus);
        }
        let picker = (self.scopes.len() > 1).then(|| {
            Segmented::new("terminal-scope")
                .items(self.scopes.iter().map(|(_, label)| label.clone()))
                .selected(self.scope)
                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                    this.scope = *ix;
                    this.error = None;
                    this.want_focus = true;
                    if let Some((scope, _)) = this.scopes.get(*ix).cloned() {
                        this.adopt_existing(scope, cx);
                    }
                    cx.notify();
                }))
        });
        let place = self
            .current()
            .map(|ix| self.sessions[ix].info.cwd.clone())
            .filter(|cwd| !cwd.is_empty());
        let body = if self.scopes.is_empty() {
            EmptyNote::new("There is no checkout to open a terminal in.").into_any_element()
        } else {
            self.render_screen(window, cx)
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(20.))
            .py(px(14.))
            .when_some(picker, |el, picker| el.child(picker))
            .when(!self.scopes.is_empty(), |el| el.child(self.render_tabs(cx)))
            .when_some(self.error.clone(), |el, error| el.child(Banner::error(error)))
            .child(body)
            .when_some(place, |el, cwd| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(theme().base.faint))
                        .font_family(MONO_FONT)
                        .child(cwd),
                )
            })
    }
}
