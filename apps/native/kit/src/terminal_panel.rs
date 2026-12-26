use autopilot_shared::api::ApiClient;
use autopilot_shared::terminal::{
    encode_key, encode_paste, exit_note, follow, grid_for, Frame, KeyPress, Outgoing, Paint,
    Run, Screen, TerminalInfo, TerminalScope, TerminalStream, TerminalUpdate, Writer,
};
use autopilot_shared::terminal_drawer::{self, Shell, Shells, Spot};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{icons, tooltip, Banner, Button, EmptyNote, Select};
use gpui::{
    canvas, div, font, prelude::*, px, AnyElement, ClickEvent, ClipboardItem, Context, EventEmitter,
    FocusHandle, FontStyle, FontWeight, HighlightStyle, Hsla, KeyBinding, KeyDownEvent, NoAction,
    ScrollHandle, ScrollWheelEvent, SharedString, StyledText, Task, UnderlineStyle, Window,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub const CONTEXT: &str = "Terminal";

pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", NoAction {}, Some(CONTEXT))]
}

const FONT_SIZE: f32 = 12.;
const LINE_HEIGHT: f32 = 16.;
const PADDING: f32 = 7.;
const FIRST_GRID: (u16, u16) = (100, 30);
const HEADER_HEIGHT: f32 = 40.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEvent {
    Hide,
}

struct Session {
    info: TerminalInfo,
    screen: Screen,
    writer: Writer,
    ended: Option<Option<i64>>,
    reconnecting: Option<String>,
    _stream: Option<TerminalStream>,
    _task: Task<()>,
}

pub struct TerminalPanel {
    client: ApiClient,
    shells: Shells,
    sessions: HashMap<String, Session>,
    listed: HashSet<TerminalScope>,
    opening: bool,
    error: Option<String>,
    focus: FocusHandle,
    want_focus: bool,
    viewport: Rc<Cell<(f32, f32)>>,
    cell_width: f32,
    tabs_scroll: ScrollHandle,
}

impl EventEmitter<TerminalEvent> for TerminalPanel {}

impl TerminalPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(|this, _| {
            this.close_all(true);
            async {}
        })
        .detach();
        Self {
            client,
            shells: Shells::default(),
            sessions: HashMap::new(),
            listed: HashSet::new(),
            opening: false,
            error: None,
            focus: cx.focus_handle(),
            want_focus: false,
            viewport: Rc::default(),
            cell_width: 7.2,
            tabs_scroll: ScrollHandle::new(),
        }
    }

    pub fn list(&mut self, spots: Vec<Spot>, cx: &mut Context<Self>) {
        if self.shells.list(spots) {
            cx.notify();
        }
    }

    pub fn choose(&mut self, spot: Spot, cx: &mut Context<Self>) {
        self.shells.choose(spot);
        self.error = None;
        self.adopt_existing(cx);
        self.show_active_tab();
        self.want_focus = true;
        cx.notify();
    }

    pub fn resume(&mut self, first: Option<&TerminalScope>, cx: &mut Context<Self>) {
        let spots = self.shells.spots();
        let first = spots.iter().find(|spot| Some(&spot.scope) == first).or(spots.first());
        if let Some(spot) = self.shells.chosen().or(first).cloned() {
            self.choose(spot, cx);
        }
        self.want_focus = true;
        cx.notify();
    }

    fn show_active_tab(&self) {
        let active = self.shells.active();
        if let Some(ix) = self.shells.open().iter().position(|shell| Some(shell.id.as_str()) == active) {
            self.tabs_scroll.scroll_to_item(ix);
        }
    }

    pub fn running(&self) -> usize {
        self.sessions.values().filter(|session| session.ended.is_none()).count()
    }

    pub fn show_fixture(
        &mut self,
        sessions: Vec<(Spot, TerminalInfo, Screen)>,
        cx: &mut Context<Self>,
    ) {
        self.shells = Shells::default();
        self.sessions.clear();
        for (spot, info, screen) in sessions {
            self.listed.insert(spot.scope.clone());
            self.shells.opened(&info.id, spot);
            self.sessions.insert(
                info.id.clone(),
                Session {
                    writer: Writer::start(&self.client, &info.id),
                    info,
                    screen,
                    ended: None,
                    reconnecting: None,
                    _stream: None,
                    _task: Task::ready(()),
                },
            );
        }
        self.resume(None, cx);
    }

    fn current(&mut self) -> Option<&mut Session> {
        self.sessions.get_mut(self.shells.active()?)
    }

    fn grid(&self) -> (u16, u16) {
        let (width, height) = self.viewport.get();
        if width <= 0.0 || height <= 0.0 {
            return FIRST_GRID;
        }
        grid_for(width - 2.0 * PADDING, height - 2.0 * PADDING, self.cell_width, LINE_HEIGHT)
    }

    fn adopt_existing(&mut self, cx: &mut Context<Self>) {
        let Some(spot) = self.shells.chosen().cloned() else { return };
        if !self.listed.insert(spot.scope.clone()) {
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let listed = {
                let scope = spot.scope.clone();
                cx.background_executor()
                    .spawn(async move { client.terminals(&scope) })
                    .await
            };
            let _ = this.update(cx, |this, cx| {
                match listed {
                    Ok(listed) => {
                        for info in listed.into_iter().filter(|info| !info.exited()) {
                            this.attach(spot.clone(), info, cx);
                        }
                    }
                    Err(_) => {
                        this.listed.remove(&spot.scope);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        let Some(spot) = self.shells.chosen().cloned() else {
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
                let scope = spot.scope.clone();
                cx.background_executor()
                    .spawn(async move { client.open_terminal(&scope, cols, rows) })
                    .await
            };
            let _ = this.update(cx, |this, cx| {
                this.opening = false;
                match opened {
                    Ok(info) => {
                        let id = info.id.clone();
                        this.attach(spot, info, cx);
                        this.shells.show(&id);
                        this.show_active_tab();
                        this.want_focus = true;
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

    fn attach(&mut self, spot: Spot, info: TerminalInfo, cx: &mut Context<Self>) {
        if self.sessions.contains_key(&info.id) {
            return;
        }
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
        self.shells.opened(&id, spot);
        self.sessions.insert(
            id,
            Session {
                info,
                screen: Screen::new(cols, rows),
                writer,
                ended: None,
                reconnecting: None,
                _stream: Some(stream),
                _task: task,
            },
        );
    }

    fn apply(&mut self, id: &str, update: TerminalUpdate) {
        let Some(session) = self.sessions.get_mut(id) else {
            return;
        };
        match update {
            TerminalUpdate::Snapshot { data, info } => {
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

    fn fit(&mut self) {
        let (cols, rows) = self.grid();
        let Some(session) = self.current() else { return };
        if session.ended.is_none() && session.screen.resize(cols, rows) {
            session.writer.send(Outgoing::Resize(cols, rows));
        }
    }

    fn close(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.sessions.remove(id).is_none() {
            return;
        }
        self.shells.closed(id);
        terminal_close(&self.client, vec![id.to_owned()], false);
        self.want_focus = true;
        cx.notify();
    }

    fn close_all(&mut self, wait: bool) {
        let ids = self.sessions.drain().map(|(id, _)| id).collect();
        terminal_close(&self.client, ids, wait);
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        let Some(session) = self.current() else { return };
        if modifiers.platform {
            if keystroke.key == "v" {
                if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    if session.ended.is_none() {
                        let data = encode_paste(&pasted, session.screen.bracketed_paste());
                        session.screen.scroll_to_live();
                        session.writer.send(Outgoing::Input(data));
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            } else if keystroke.key == "c" {
                let shown = session.screen.text();
                cx.write_to_clipboard(ClipboardItem::new_string(shown));
                cx.stop_propagation();
            }
            return;
        }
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
        let Some(session) = self.current() else { return };
        let lines = f32::from(event.delta.pixel_delta(px(LINE_HEIGHT)).y) / LINE_HEIGHT;
        let lines = lines.round() as isize;
        if lines != 0 {
            session.screen.scroll(lines);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn render_tab(&self, shell: &Shell, cx: &mut Context<Self>) -> Option<AnyElement> {
        let base = theme().base;
        let session = self.sessions.get(&shell.id)?;
        let id = shell.id.clone();
        let closing = id.clone();
        let selected = self.shells.active() == Some(id.as_str());
        let name = match session.ended {
            Some(_) => format!("{} (ended)", session.info.name),
            None => session.info.name.clone(),
        };
        let tab = div()
            .id(SharedString::from(format!("terminal-tab-{id}")))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(4.))
            .py(px(3.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(text::small())
            .map(|el| match selected {
                true => el.bg(color(base.panel_3)).text_color(color(base.text)),
                false => el.text_color(color(base.dim)).hover(move |el| el.text_color(color(base.text))),
            })
            .tooltip(tooltip(format!("{} · {name}", shell.spot.label)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.shells.show(&id);
                this.want_focus = true;
                cx.notify();
            }))
            .child(div().max_w(px(170.)).truncate().child(shell.spot.label.clone()))
            .child(div().text_color(color(base.faint)).child(name))
            .child(
                div()
                    .id(SharedString::from(format!("terminal-close-{closing}")))
                    .px(px(5.))
                    .rounded(px(3.))
                    .text_color(color(base.faint))
                    .hover(move |el| el.bg(color(base.line)).text_color(color(base.text)))
                    .tooltip(tooltip("End this shell"))
                    .child("×")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.close(&closing, cx);
                    })),
            );
        Some(tab.into_any_element())
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let spots = self.shells.spots();
        let choices = spots.to_vec();
        let picker = Select::new("terminal-spot")
            .compact()
            .upward()
            .options(spots.iter().map(|spot| spot.label.clone()))
            .selected(self.shells.chosen_index())
            .placeholder("Choose an agent or repository")
            .disabled(spots.is_empty())
            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(spot) = choices.get(*ix) {
                    this.choose(spot.clone(), cx);
                }
            }));
        let tabs: Vec<AnyElement> = self.shells.open().iter().filter_map(|shell| self.render_tab(shell, cx)).collect();
        let active = self.shells.active().and_then(|id| self.sessions.get(id));
        let place = match active.map(|session| session.info.cwd.as_str()) {
            Some(cwd) if !cwd.is_empty() => format!("{} · {cwd}", terminal_drawer::WHERE_HINT),
            _ => terminal_drawer::WHERE_HINT.to_owned(),
        };
        div()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .child(icons::line("terminal", 15., base.dim))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(terminal_drawer::TITLE))
            .child(div().flex_none().max_w(px(280.)).child(picker))
            .child(
                div()
                    .id("terminal-tabs")
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&self.tabs_scroll)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .children(tabs),
            )
            .child(
                Button::new("terminal-new", "New terminal")
                    .pending(self.opening)
                    .disabled(self.shells.chosen().is_none())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open(cx))),
            )
            .child(
                div()
                    .id("terminal-where")
                    .flex_none()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .tooltip(tooltip(place))
                    .child(terminal_drawer::WHERE),
            )
            .child(
                Button::new("terminal-hide", "Hide")
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(TerminalEvent::Hide))),
            )
            .into_any_element()
    }

    fn render_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let weak = cx.entity().downgrade();
        let viewport = self.viewport.clone();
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

        self.cell_width = measure_cell_width(window);
        self.fit();
        let Some(session) = self.shells.active().and_then(|id| self.sessions.get(id)) else {
            let note = match self.shells.chosen() {
                Some(spot) => format!("No terminal open in {}. Open one to work in its checkout.", spot.label),
                None if self.shells.spots().is_empty() => "Open a project to use a terminal in one of its checkouts.".to_owned(),
                None => "Choose an agent or repository, then open a terminal in its checkout.".to_owned(),
            };
            return div()
                .flex_1()
                .min_h_0()
                .relative()
                .track_focus(&self.focus)
                .child(measure)
                .child(EmptyNote::new(note))
                .into_any_element();
        };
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
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(theme().base.panel))
            .border_t_1()
            .border_color(color(theme().base.line))
            .child(self.render_header(cx))
            .when_some(self.error.clone(), |el, error| el.child(div().px(px(16.)).pb(px(8.)).child(Banner::error(error))))
            .child(div().flex_1().min_h_0().px(px(10.)).pb(px(8.)).flex().flex_col().child(self.render_screen(window, cx)))
    }
}
