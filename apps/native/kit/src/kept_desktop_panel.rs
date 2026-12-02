//! The workstream's Try tab: the finished ticket's virtual desktop, streamed
//! into the app so the user can try what it built without leaving Autopilot.
//!
//! When a run in a project with a Linux virtual desktop ends, the computer
//! suspends its desktop and keeps it. This panel shows where it stands, opens
//! it (the user sees it starting), then reads its screen a few times a second
//! and sends the mouse and keyboard to it. Everything goes through the control
//! plane's `/api/workstreams/:id/desktop…`; the desktop's address and password
//! stay on its computer. The wording and the pointer and key rules are in
//! `autopilot_shared::kept_desktop`.

use crate::WriteStatus;
use autopilot_shared::api::ApiClient;
use autopilot_shared::kept_desktop::{self as kept, KeptState, KeptView};
use autopilot_shared::terminal::KeyPress;
use autopilot_ui::images::{self, Picture};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button, EmptyNote};
use gpui::{
    canvas, div, img, prelude::*, px, AnyElement, ClickEvent, Context, FocusHandle, Image,
    KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, NoAction,
    ObjectFit, ScrollWheelEvent, Window,
};
use serde_json::Value;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The key context of the focused screen.
pub const CONTEXT: &str = "KeptDesktop";

/// The keys the app binds that the desktop needs for itself.
pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", NoAction {}, Some(CONTEXT))]
}

/// A screen nobody has drawn for this long stops being read.
const IDLE: Duration = Duration::from_millis(2_000);

/// How long to wait before reading the state again after a failed read.
const RETRY: Duration = Duration::from_millis(1_500);

/// The pixels a wheel line scrolls.
const LINE: f32 = 40.;

pub struct KeptDesktopPanel {
    client: ApiClient,
    workstream_id: String,
    view: KeptView,
    loaded: bool,
    status: WriteStatus,
    /// Opening or suspending is in flight.
    switching: bool,
    picture: Option<Picture>,
    /// Pictures replaced by newer ones, released the next time the panel draws.
    retired: Vec<Arc<Image>>,
    focus: FocusHandle,
    /// Where the screen was last drawn: left, top, width, height in window units.
    bounds: Rc<Cell<(f32, f32, f32, f32)>>,
    last_drawn: Instant,
    streaming: bool,
    /// Input waiting to be sent, with one request in flight at a time.
    queue: Vec<Value>,
    sending: bool,
    held: u8,
    /// A fixture shows what it was given and never reads or sends anything.
    fixture: bool,
}

impl KeptDesktopPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        Self {
            client,
            workstream_id: String::new(),
            view: KeptView::default(),
            loaded: false,
            status: WriteStatus::default(),
            switching: false,
            picture: None,
            retired: Vec::new(),
            focus: cx.focus_handle(),
            bounds: Rc::new(Cell::new((0., 0., 0., 0.))),
            last_drawn: Instant::now(),
            streaming: false,
            queue: Vec::new(),
            sending: false,
            held: 0,
            fixture: false,
        }
    }

    /// Show the desktop of `workstream_id`: read where it stands, and stream
    /// it while it is open. Called each time the tab is drawn.
    pub fn visit(&mut self, workstream_id: &str, cx: &mut Context<Self>) {
        if self.workstream_id != workstream_id {
            self.workstream_id = workstream_id.to_owned();
            self.view = KeptView::default();
            self.loaded = false;
            self.status = WriteStatus::default();
            self.switching = false;
            self.queue.clear();
            self.held = 0;
            self.retire_picture();
            self.fixture = false;
        }
        if self.fixture {
            return;
        }
        if !self.loaded {
            self.loaded = true;
            self.load(cx);
        } else if self.view.state == KeptState::Running {
            self.stream(cx);
        }
    }

    /// Show a state without asking the control plane, for a fixture rendering.
    pub fn show_fixture(&mut self, view: KeptView, picture: Option<Picture>) {
        self.fixture = true;
        self.loaded = true;
        self.view = view;
        self.picture = picture;
    }

    fn retire_picture(&mut self) {
        if let Some(Picture::Ready { image, .. }) = self.picture.take() {
            self.retired.push(image);
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let id = self.workstream_id.clone();
        let request = id.clone();
        crate::screen::fetch(
            &self.client,
            cx,
            move |client| client.kept_desktop(&request),
            move |this, result, cx| {
                if this.workstream_id != id {
                    return;
                }
                match result {
                    Ok(view) => {
                        this.view = view;
                        this.status.error = None;
                    }
                    Err(error) => {
                        this.view.state = KeptState::Unavailable;
                        this.status.error = Some(error.message());
                    }
                }
                if this.view.state == KeptState::Running {
                    this.stream(cx);
                }
            },
        );
    }

    fn switch(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.switching || self.fixture {
            return;
        }
        self.switching = true;
        self.status = WriteStatus::default();
        if open {
            self.view.state = KeptState::Starting;
        } else {
            self.retire_picture();
        }
        let id = self.workstream_id.clone();
        let request = id.clone();
        crate::screen::fetch(
            &self.client,
            cx,
            move |client| client.kept_desktop_switch(&request, open),
            move |this, result, cx| {
                if this.workstream_id != id {
                    return;
                }
                this.switching = false;
                match result {
                    Ok(view) => this.view = view,
                    Err(error) => {
                        this.status.error = Some(error.message());
                        // Where it stands now: it may be open after all, or gone.
                        this.load(cx);
                    }
                }
                if this.view.state == KeptState::Running {
                    this.stream(cx);
                }
            },
        );
        cx.notify();
    }

    /// Read the screen until it closes or the tab is no longer drawn.
    fn stream(&mut self, cx: &mut Context<Self>) {
        if self.streaming || self.fixture {
            return;
        }
        self.streaming = true;
        let (client, id) = (self.client.clone(), self.workstream_id.clone());
        cx.spawn(async move |this, cx| {
            loop {
                let watching = this
                    .update(cx, |this, _| {
                        this.workstream_id == id
                            && this.view.state == KeptState::Running
                            && this.last_drawn.elapsed() < IDLE
                    })
                    .unwrap_or(false);
                if !watching {
                    let _ = this.update(cx, |this, _| {
                        if this.workstream_id == id {
                            this.streaming = false;
                        }
                    });
                    return;
                }
                let (reader, read) = (client.clone(), id.clone());
                let frame = cx
                    .background_executor()
                    .spawn(async move { reader.kept_desktop_frame(&read) })
                    .await;
                let failed = frame.is_err();
                let _ = this.update(cx, |this, cx| {
                    if this.workstream_id != id {
                        return;
                    }
                    match frame {
                        Ok(bytes) => {
                            this.status.error = None;
                            this.retire_picture();
                            this.picture = Some(images::decode(bytes));
                        }
                        Err(error) => this.status.error = Some(error.message()),
                    }
                    cx.notify();
                });
                if failed {
                    // The desktop may have suspended itself or gone: ask where it stands.
                    cx.background_executor().timer(RETRY).await;
                    let _ = this.update(cx, |this, cx| {
                        this.streaming = false;
                        if this.workstream_id == id {
                            this.view.state = KeptState::Unknown;
                            this.load(cx);
                        }
                    });
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(kept::FRAME_INTERVAL_MS))
                    .await;
            }
        })
        .detach();
    }

    /// Send `event` to the desktop; pointer moves queued behind each other collapse to the newest.
    fn send(&mut self, event: Value, cx: &mut Context<Self>) {
        if self.fixture || self.view.state != KeptState::Running {
            return;
        }
        let is_move = |event: &Value| event["type"] == "pointer";
        if is_move(&event) && self.queue.last().is_some_and(|last| is_move(last) && last["buttons"] == event["buttons"]) {
            self.queue.pop();
        }
        self.queue.push(event);
        self.flush(cx);
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        if self.sending || self.queue.is_empty() {
            return;
        }
        self.sending = true;
        let events = std::mem::take(&mut self.queue);
        let id = self.workstream_id.clone();
        let request = id.clone();
        crate::screen::fetch(
            &self.client,
            cx,
            move |client| client.kept_desktop_input(&request, events),
            move |this, result, cx| {
                this.sending = false;
                if this.workstream_id != id {
                    return;
                }
                if let Err(error) = result {
                    this.status.error = Some(error.message());
                }
                this.flush(cx);
            },
        );
    }

    /// The desktop pixel under a window position, with the current picture's size.
    fn point(&self, position: gpui::Point<gpui::Pixels>) -> Option<(u32, u32)> {
        let Some(Picture::Ready { size: Some(frame), .. }) = &self.picture else { return None };
        let (left, top, width, height) = self.bounds.get();
        let local = (f32::from(position.x) - left, f32::from(position.y) - top);
        Some(kept::desktop_point(local, *frame, (width, height)))
    }

    fn on_mouse(&mut self, button: MouseButton, down: bool, position: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let bit = match button {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 4,
            _ => return,
        };
        if down {
            self.held |= bit;
        } else {
            self.held &= !bit;
        }
        if let Some(point) = self.point(position) {
            self.send(kept::pointer_event(point, self.held), cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        let press = KeyPress {
            key: &keystroke.key,
            text: keystroke.key_char.as_deref(),
            control: modifiers.control,
            alt: modifiers.alt,
            shift: modifiers.shift,
            platform: modifiers.platform,
        };
        if let Some(input) = kept::key_event(&press) {
            self.send(input, cx);
            cx.stop_propagation();
        }
    }

    fn render_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let focused = self.focus.is_focused(window);
        let bounds = self.bounds.clone();
        let measure = canvas(
            move |area, _, _| {
                bounds.set((
                    f32::from(area.origin.x),
                    f32::from(area.origin.y),
                    f32::from(area.size.width),
                    f32::from(area.size.height),
                ));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let picture = match &self.picture {
            Some(Picture::Ready { image, .. }) => {
                Some(img(image.clone()).size_full().object_fit(ObjectFit::Contain).into_any_element())
            }
            _ => None,
        };
        div()
            .id("kept-desktop-screen")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .flex_1()
            .min_h_0()
            .relative()
            .rounded(theme().radius())
            .border_1()
            .border_color(color(if focused { base.accent_dim } else { base.line }))
            .bg(color(base.bg))
            .overflow_hidden()
            .child(measure)
            .children(picture)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus);
                    this.on_mouse(MouseButton::Left, true, event.position, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.on_mouse(MouseButton::Right, true, event.position, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.on_mouse(MouseButton::Middle, true, event.position, cx)
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.on_mouse(MouseButton::Left, false, event.position, cx)
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.on_mouse(MouseButton::Right, false, event.position, cx)
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.on_mouse(MouseButton::Middle, false, event.position, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let Some(point) = this.point(event.position) {
                    this.send(kept::pointer_event(point, this.held), cx);
                }
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let lines = f32::from(event.delta.pixel_delta(px(LINE)).y) / LINE;
                let lines = -(lines.round() as i32);
                if let (Some(point), true) = (this.point(event.position), lines != 0) {
                    this.send(kept::scroll_event(point, lines), cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_key(event, cx)))
            .into_any_element()
    }
}

impl Render for KeptDesktopPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_drawn = Instant::now();
        for old in self.retired.drain(..) {
            if let Some(render) = old.clone().get_render_image(window, cx) {
                let _ = window.drop_image(render);
            }
            old.remove_asset(cx);
        }
        let base = theme().base;
        let state = self.view.state;
        let running = state == KeptState::Running;
        let action = if running {
            Some(
                Button::new("kept-desktop-suspend", "Suspend")
                    .pending(self.switching)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.switch(false, cx))),
            )
        } else if state.can_open() || state == KeptState::Starting {
            Some(
                Button::new("kept-desktop-open", "Open the desktop")
                    .primary()
                    .pending(self.switching)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.switch(true, cx))),
            )
        } else {
            None
        };
        let head = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(text::body())
                            .text_color(color(base.text))
                            .child(state.headline()),
                    )
                    .child(hint_text(if running {
                        "Click the screen to use your mouse and keyboard in it. It suspends again when you leave."
                    } else {
                        kept::empty_hint(state)
                    })),
            )
            .children(action);
        let body = if running && self.picture.is_some() {
            self.render_screen(window, cx)
        } else if running {
            EmptyNote::new("Connecting to the screen…").into_any_element()
        } else if state == KeptState::Starting {
            EmptyNote::new("Starting the virtual machine…").into_any_element()
        } else {
            EmptyNote::new(state.headline()).into_any_element()
        };
        div()
            .id("kept-desktop-tab")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(20.))
            .py(px(14.))
            .child(head)
            .children(self.status.banners())
            .child(body)
    }
}
