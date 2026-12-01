//! The infinite canvas: room outlines with their legends, frames with their
//! tags and sheets, the links between actions and frames, the navigation
//! HUD, and the pointer and keyboard input that pan, zoom, select and move.
//! It draws the application canvas, or an open design ticket's isolated
//! canvas with the same navigation (pan, zoom, Fit, the HUD and keys) and
//! each proposal's choice under it instead of the editing.

use super::bench::{Probe, Step};
use super::design;
use super::model::{self, connectors, Canvas, Segment, FRAME_H, FRAME_W, TAG_H, ZOOM_IN, ZOOM_OUT};
use super::sheet::{self, palette, Mode, Pick, SheetArt, SheetSpec};
use super::tickets::{self, Ticket};
use super::{CanvasScreen, Drag, Overlay};
use autopilot_shared::viewport::{wheel_zoom, Rect};
use autopilot_ui::theme::{color, text, theme, translucent};
use autopilot_ui::{Button, EmptyNote};
use gpui::{
    canvas, div, point, prelude::*, px, AnyElement, Bounds, ClickEvent, Context, Focusable,
    FontWeight, KeyBinding, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, ScrollDelta, ScrollWheelEvent, SharedString, Window,
};
use std::rc::Rc;

gpui::actions!(
    canvas_board,
    [
        Undo,
        Redo,
        Fit,
        ZoomIn,
        ZoomOut,
        HandTool,
        SelectTool,
        PanLeft,
        PanRight,
        PanUp,
        PanDown,
        CloseOverlay,
        RemoveElement
    ]
);

const CONTEXT: &str = "CanvasBoard";
/// How far the arrow keys pan.
const PAN_STEP: f64 = 55.;
/// A press moves this far before it is a drag rather than a click.
const DRAG_SLOP: f64 = 4.;
/// The ground's dots sit this many world points apart, and never closer
/// than the gap on screen.
const GROUND_PITCH: f64 = 18.;
const GROUND_MIN_GAP: f64 = 16.;
/// What lies this many screen points outside the canvas is still drawn, so
/// a frame's tag or a link's label does not pop in at the edge.
const CULL_MARGIN: f64 = 48.;

/// The canvas's keys; plain keys only while the canvas, not a field, has focus.
pub fn bindings() -> Vec<KeyBinding> {
    let context = Some(CONTEXT);
    vec![
        KeyBinding::new("cmd-z", Undo, context),
        KeyBinding::new("cmd-shift-z", Redo, context),
        KeyBinding::new("0", Fit, context),
        KeyBinding::new("=", ZoomIn, context),
        KeyBinding::new("+", ZoomIn, context),
        KeyBinding::new("-", ZoomOut, context),
        KeyBinding::new("h", HandTool, context),
        KeyBinding::new("v", SelectTool, context),
        KeyBinding::new("left", PanLeft, context),
        KeyBinding::new("right", PanRight, context),
        KeyBinding::new("up", PanUp, context),
        KeyBinding::new("down", PanDown, context),
        KeyBinding::new("escape", CloseOverlay, context),
        KeyBinding::new("backspace", RemoveElement, context),
        KeyBinding::new("delete", RemoveElement, context),
    ]
}

/// The canvas's own colours: the dotted ground, room outlines and links.
mod ground {
    pub const BG: u32 = 0x101215;
    pub const DOT: u32 = 0x333843;
    pub const ROOM_EDGE: u32 = 0x344056;
    pub const ROOM_FILL: u32 = 0x18223280;
    pub const ALT_EDGE: u32 = 0x423a58;
    pub const ALT_FILL: u32 = 0x261d3280;
    pub const APP_EDGE: u32 = 0x2f5240;
    pub const APP_FILL: u32 = 0x16261d80;
    pub const LINK: u32 = 0x88aaff;
    pub const ALT_LINK: u32 = 0xbca0f6;
    pub const LABEL: u32 = 0xc1d2ef;
    pub const PIN: u32 = 0xe8ba62;
}

fn f(value: Pixels) -> f64 {
    f32::from(value) as f64
}

/// Which document the board draws.
#[derive(Clone, Copy)]
enum Board<'a> {
    /// The application canvas, its views glowing with the tickets waiting there.
    App { tickets: &'a [Ticket] },
    /// A design ticket's isolated canvas: its rounds of proposals, each to choose.
    Isolated { ticket: &'a Ticket },
}

impl CanvasScreen {
    fn local(&self, position: Point<Pixels>) -> (f64, f64) {
        let origin = self.bounds.get().map(|b| b.origin).unwrap_or_default();
        (f(position.x - origin.x), f(position.y - origin.y))
    }

    fn panning(&self) -> bool {
        self.hand || self.space
    }

    fn begin_pan(&mut self, event: &MouseDownEvent, window: &mut Window, _: &mut Context<Self>) {
        self.focus.focus(window);
        self.drag = Some(Drag::Pan {
            from: (f(event.position.x), f(event.position.y)),
            pan: self.viewport.pan,
            moved: false,
        });
    }

    fn begin_move(
        &mut self,
        id: String,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panning() || event.modifiers.shift {
            return;
        }
        cx.stop_propagation();
        self.focus.focus(window);
        let Some(frame) = self.board_canvas().and_then(|canvas| canvas.frame(&id)) else {
            return;
        };
        let origin = (frame.x, frame.y);
        self.drag = Some(Drag::Frame {
            id: id.clone(),
            from: (f(event.position.x), f(event.position.y)),
            origin,
            moved: false,
        });
        // A proposal is moved, not selected: selection is the application canvas's.
        if self.ticket.is_none() {
            self.select(id, None, false, cx);
        }
    }

    /// Start carrying the element just clicked on the selected design frame.
    pub(super) fn begin_node_drag(&mut self, frame: String, node: String, at: Point<Pixels>) {
        self.drag = Some(Drag::Node {
            frame,
            node,
            from: (f(at.x), f(at.y)),
            moved: false,
        });
    }

    /// Let go of a carried element: it is offset or reordered, as a draft edit.
    fn drop_node(
        &mut self,
        frame: &str,
        node: &str,
        from: (f64, f64),
        to: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(frame) = self.canvas().and_then(|canvas| canvas.frame(frame)) else {
            return;
        };
        let (Some(design), Some(laid)) = (frame.design.as_ref(), self.laid_out(frame, window))
        else {
            return;
        };
        // The sheet fits the screen into the frame, so a screen point is
        // `fit` times a design point at this zoom.
        let zoom = self.viewport.zoom;
        let page = Some((laid.w, laid.h));
        let fit = ((FRAME_W * zoom) / laid.w.max(1.))
            .min(((frame.height_for(page) - TAG_H) * zoom) / laid.h.max(1.));
        let delta = ((f(to.x) - from.0) / fit, (f(to.y) - from.1) / fit);
        let ops = match design::layout::plan_move(&design.root, &laid, node, delta) {
            Some(design::layout::Moved::Offset { x, y }) => {
                vec![design::update_many(
                    &frame.id,
                    node,
                    serde_json::json!({ "x": x, "y": y }),
                )]
            }
            Some(design::layout::Moved::Reorder { parent, index }) => {
                vec![design::move_to(&frame.id, node, &parent, index)]
            }
            None => return,
        };
        let label = design
            .root
            .find(node)
            .map_or_else(String::new, |n| n.label());
        let title = format!("Moved {label} on {}", frame.name);
        self.edit(ops, Some(title), cx);
    }

    fn drag_to(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let zoom = self.viewport.zoom;
        let at = (f(event.position.x), f(event.position.y));
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let (from, moved) = match drag {
            Drag::Pan { from, moved, .. }
            | Drag::Frame { from, moved, .. }
            | Drag::Node { from, moved, .. } => (*from, moved),
        };
        let delta = (at.0 - from.0, at.1 - from.1);
        if !*moved && delta.0.hypot(delta.1) < DRAG_SLOP {
            return;
        }
        *moved = true;
        match drag.clone() {
            Drag::Pan { pan, .. } => self.viewport.pan = (pan.0 + delta.0, pan.1 + delta.1),
            Drag::Node { .. } => {}
            Drag::Frame { id, origin, .. } => {
                if let Some(frame) = self
                    .board_canvas_mut()
                    .and_then(|canvas| canvas.frames.iter_mut().find(|frame| frame.id == id))
                {
                    frame.x = (origin.0 + delta.0 / zoom).round();
                    frame.y = (origin.1 + delta.1 / zoom).round();
                }
            }
        }
        cx.notify();
    }

    fn end_drag(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        match drag {
            Drag::Frame {
                id, moved: true, ..
            } => {
                if let Some(frame) = self.board_canvas().and_then(|canvas| canvas.frame(&id)) {
                    let ops = vec![model::move_to(&frame.id, frame.x, frame.y)];
                    let title = format!("Moved {}", frame.name);
                    if self.ticket.is_some() {
                        self.move_on_ticket(ops, title, cx);
                    } else {
                        self.edit(ops, Some(title), cx);
                    }
                }
            }
            Drag::Node {
                frame,
                node,
                from,
                moved: true,
            } => self.drop_node(&frame, &node, from, event.position, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let factor = match event.delta {
            ScrollDelta::Pixels(delta) => wheel_zoom(f(delta.y), 0.),
            ScrollDelta::Lines(delta) => wheel_zoom(0., delta.y as f64),
        };
        let anchor = self.local(event.position);
        self.zoom_by(factor, Some(anchor), cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "space" && !self.space {
            self.space = true;
            cx.notify();
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "space" {
            self.space = false;
            cx.notify();
        }
    }

    fn pan_key(&mut self, dx: f64, dy: f64, cx: &mut Context<Self>) {
        self.viewport.pan_by(dx, dy);
        cx.notify();
    }

    pub(super) fn render_board(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(probe) = &self.probe {
            probe.start();
        }
        let loaded = self.board_canvas().is_some();
        if !self.fitted && loaded && self.bounds.get().is_some() {
            self.fitted = true;
            self.fit(cx);
            if let Some(factor) = self.initial_zoom.take() {
                self.zoom_by(factor, None, cx);
            }
        }
        let shown = self.fitted && loaded;
        if let Some(probe) = self.probe.clone() {
            probe.drive(window, cx);
            for step in probe.moves(shown).unwrap_or_default() {
                match step {
                    Step::Zoom(factor) => self.zoom_by(factor, None, cx),
                    Step::Pan(dx, dy) => self.viewport.pan_by(dx, dy),
                    Step::Phase(_) => {}
                }
            }
        }
        // The document is lent to the frame, not copied every frame: its
        // HTML screens can be large.
        let empty = Canvas::default();
        if let Some(open) = self.ticket.as_mut() {
            let page = open.page.take();
            let ticket = page
                .as_ref()
                .map(|page| page.ticket.clone())
                .unwrap_or_default();
            let canvas_doc = page.as_ref().map_or(&empty, |page| &page.canvas);
            let board = self.render_document(
                canvas_doc,
                Board::Isolated { ticket: &ticket },
                page.is_some(),
                window,
                cx,
            );
            if let Some(open) = self.ticket.as_mut() {
                open.page = page;
            }
            return board;
        }
        let page = self.page.take();
        let canvas_doc = page.as_ref().map_or(&empty, |page| &page.canvas);
        let tickets = page.as_ref().map_or(&[][..], |page| &page.tickets[..]);
        let board = self.render_document(
            canvas_doc,
            Board::App { tickets },
            page.is_some(),
            window,
            cx,
        );
        self.page = page;
        board
    }

    fn render_document(
        &mut self,
        canvas_doc: &Canvas,
        doc: Board<'_>,
        loaded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let isolated = matches!(doc, Board::Isolated { .. });
        let approving = self.approving();
        let view = self.viewport;
        let zoom = view.zoom as f32;
        // Only what the canvas shows is built: zoomed in on a few screens,
        // the rest of the document costs nothing.
        let (view_w, view_h) = self.view_size();
        let shown = view
            .visible(view_w, view_h)
            .inflate(CULL_MARGIN / view.zoom.max(f64::EPSILON));

        // The ground and the canvas's bounds, painted first.
        let bounds_cell = self.bounds.clone();
        let ground = canvas(
            move |bounds, _, _| bounds_cell.set(Some(bounds)),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let step = view.grid_step(GROUND_PITCH, GROUND_MIN_GAP);
                let dot = color(ground::DOT);
                let (w, h) = (f(bounds.size.width), f(bounds.size.height));
                let mut x = view.pan.0.rem_euclid(step);
                while x < w {
                    let mut y = view.pan.1.rem_euclid(step);
                    while y < h {
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(bounds.left() + px(x as f32), bounds.top() + px(y as f32)),
                                gpui::size(px(1.), px(1.)),
                            ),
                            dot,
                        ));
                        y += step;
                    }
                    x += step;
                }
            },
        )
        .absolute()
        .inset_0();

        // Links, over the room outlines and under the frames.
        let routes: Vec<_> = connectors(canvas_doc, |frame| self.shows_room(canvas_doc, &frame.room))
            .into_iter()
            .filter(|(route, _, _)| route_bounds(route).intersects(&shown))
            .collect();
        let paint_routes = routes.clone();
        let wires = canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let at = |(x, y): (f64, f64)| {
                    let (sx, sy) = view.to_screen(x, y);
                    point(bounds.left() + px(sx as f32), bounds.top() + px(sy as f32))
                };
                let width = px((1.6 * view.zoom).max(1.) as f32);
                for (route, _, alternative) in &paint_routes {
                    let hue = color(if *alternative {
                        ground::ALT_LINK
                    } else {
                        ground::LINK
                    });
                    let mut path = PathBuilder::stroke(width);
                    if route.restart {
                        let dash = px((4. * view.zoom).max(2.) as f32);
                        path = path.dash_array(&[dash, dash]);
                    }
                    path.move_to(at(route.start));
                    let mut last = route.start;
                    let mut toward = route.start;
                    for segment in &route.segments {
                        match *segment {
                            Segment::Line(to) => {
                                path.line_to(at(to));
                                toward = last;
                                last = to;
                            }
                            Segment::Cubic { ctrl_a, ctrl_b, to } => {
                                path.cubic_bezier_to(at(to), at(ctrl_a), at(ctrl_b));
                                toward = ctrl_b;
                                last = to;
                            }
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, hue);
                    }
                    // The arrowhead, along the last stretch.
                    let (dx, dy) = (last.0 - toward.0, last.1 - toward.1);
                    let length = dx.hypot(dy).max(0.001);
                    let (ux, uy) = (dx / length, dy / length);
                    let size = 7.;
                    let back = (last.0 - ux * size, last.1 - uy * size);
                    let left = (back.0 - uy * size * 0.5, back.1 + ux * size * 0.5);
                    let right = (back.0 + uy * size * 0.5, back.1 - ux * size * 0.5);
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[at(last), at(left), at(right)], true);
                    if let Ok(head) = head.build() {
                        window.paint_path(head, hue);
                    }
                    // The dot where the link leaves the action.
                    let start = at(route.start);
                    let r = px((3. * view.zoom).max(1.5) as f32);
                    window.paint_quad(
                        gpui::fill(
                            Bounds::new(
                                point(start.x - r, start.y - r),
                                gpui::size(r * 2., r * 2.),
                            ),
                            hue,
                        )
                        .corner_radii(r),
                    );
                }
            },
        )
        .absolute()
        .inset_0();

        let mut board = div()
            .id("canvas-board")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(color(ground::BG))
            .when(
                self.panning() || matches!(self.drag, Some(Drag::Pan { moved: true, .. })),
                |el| el.cursor_grab(),
            )
            // Undo, redo and removing elements edit the application canvas.
            .when(!isolated, |el| {
                el.on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
                    .on_action(cx.listener(|this, _: &Redo, _, cx| this.redo(cx)))
                    .on_action(cx.listener(|this, _: &RemoveElement, _, cx| this.remove_node(cx)))
            })
            .on_action(cx.listener(|this, _: &Fit, _, cx| this.fit(cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_by(ZOOM_IN, None, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_by(ZOOM_OUT, None, cx)))
            .on_action(cx.listener(|this, _: &HandTool, _, cx| {
                this.hand = true;
                cx.notify()
            }))
            .on_action(cx.listener(|this, _: &SelectTool, _, cx| {
                this.hand = false;
                cx.notify()
            }))
            .on_action(cx.listener(|this, _: &PanLeft, _, cx| this.pan_key(PAN_STEP, 0., cx)))
            .on_action(cx.listener(|this, _: &PanRight, _, cx| this.pan_key(-PAN_STEP, 0., cx)))
            .on_action(cx.listener(|this, _: &PanUp, _, cx| this.pan_key(0., PAN_STEP, cx)))
            .on_action(cx.listener(|this, _: &PanDown, _, cx| this.pan_key(0., -PAN_STEP, cx)))
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| {
                this.overlay = None;
                cx.notify()
            }))
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_pan))
            .on_mouse_move(cx.listener(Self::drag_to))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::end_drag))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .child(ground);

        // Room outlines and their legends.
        for room in canvas_doc
            .rooms
            .iter()
            .filter(|room| self.shows_room(canvas_doc, &room.id))
        {
            let Some(rect) = canvas_doc
                .room_rect(&room.id)
                .filter(|rect| rect.intersects(&shown))
            else {
                continue;
            };
            let (left, top) = view.to_screen(rect.min_x, rect.min_y);
            let (edge, fill) = if room.is_app() {
                (ground::APP_EDGE, ground::APP_FILL)
            } else if room.stamp == "A" {
                (ground::ROOM_EDGE, ground::ROOM_FILL)
            } else {
                (ground::ALT_EDGE, ground::ALT_FILL)
            };
            let room_id = room.id.clone();
            // The room's legend is canvas chrome, not part of the screens: it
            // stays legible instead of growing to cover the screen at deep zoom.
            let chrome = zoom.min(1.25);
            let legend = div()
                .absolute()
                .top(px(13. * chrome))
                .left(px(14. * chrome))
                .flex()
                .items_center()
                .gap(px(10. * chrome))
                .child(
                    div()
                        .text_size(px(10. * chrome))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(0xa9b8d3))
                        .child(room.stamp.clone()),
                )
                .child(
                    div()
                        .text_size(px(15. * chrome))
                        .font_weight(FontWeight::BOLD)
                        .text_color(color(base.text))
                        .child(room.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(11. * chrome))
                        .text_color(color(base.dim))
                        .child(room.state()),
                )
                // Full screen shows the application canvas's rooms.
                .when(zoom >= 0.35 && !isolated, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(format!("canvas-focus-{}", room.id)))
                            .px(px(7. * chrome))
                            .py(px(3. * chrome))
                            .rounded(px(5. * chrome))
                            .border_1()
                            .border_color(color(base.line))
                            .bg(color(base.panel_2))
                            .text_size(px(11. * chrome))
                            .text_color(color(base.text))
                            .cursor_pointer()
                            .hover(|el| el.border_color(color(base.accent)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.overlay = Some(Overlay::Focus(room_id.clone()));
                                cx.notify();
                            }))
                            .child("⛶ Full screen"),
                    )
                });
            board = board.child(
                div()
                    .absolute()
                    .left(px(left as f32))
                    .top(px(top as f32))
                    .w(px(view.scale(rect.width()) as f32))
                    .h(px(view.scale(rect.height()) as f32))
                    .rounded(px(12. * zoom))
                    .border_1()
                    .border_color(color(edge))
                    .bg(translucent(fill))
                    .child(legend),
            );
        }

        board = board.child(wires);

        // Frames: the tag to select and drag, the sheet, the note pin.
        let selected = self.selected.clone();
        for frame in canvas_doc.frames.iter().filter(|frame| {
            self.shows_room(canvas_doc, &frame.room) && frame.rect().intersects(&shown)
        }) {
            let (left, top) = view.to_screen(frame.x, frame.y);
            let is_selected = !isolated && selected.as_deref() == Some(frame.id.as_str());
            let picked = !isolated && self.picked.contains(&frame.id);
            let alternative = canvas_doc
                .room(&frame.room)
                .is_some_and(|room| !room.is_app() && room.stamp != "A");
            let id = frame.id.clone();
            let click_id = frame.id.clone();
            let note_id = frame.id.clone();
            let pin_zoom = zoom.min(1.5);
            let pin = (!frame.note.is_empty()).then(|| {
                let pin = div()
                    .id(SharedString::from(format!("canvas-pin-{}", frame.id)))
                    .ml_auto()
                    .size(px(18. * pin_zoom))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(color(ground::PIN))
                    .text_color(color(0x281d08))
                    .text_size(px(10. * pin_zoom))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child("1");
                // The note is edited in the application canvas's inspector.
                if isolated {
                    return pin.into_any_element();
                }
                pin.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.select(note_id.clone(), None, false, cx);
                        this.fields.note.read(cx).focus_handle(cx).focus(window);
                    }))
                    .into_any_element()
            });
            let tag = div()
                .id(SharedString::from(format!("canvas-tag-{}", frame.id)))
                .h(px((TAG_H as f32) * zoom))
                .flex()
                .items_center()
                .gap(px(7. * zoom))
                .text_size(px(13. * zoom))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(if is_selected { base.accent } else { base.text }))
                // The tag moves the frame, a proposal too, so frames that
                // landed on each other can be pulled apart.
                .cursor_move()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.begin_move(id.clone(), event, window, cx)
                    }),
                )
                .when(!isolated, |el| {
                    el.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if event.modifiers().shift {
                            this.select(click_id.clone(), None, true, cx);
                        }
                    }))
                })
                .child(frame.name.clone())
                .when(picked, |el| {
                    el.child(
                        div()
                            .px(px(4. * zoom.min(1.5)))
                            .rounded(px(3. * zoom.min(1.5)))
                            .bg(color(0x203a2a))
                            .text_color(color(0xb5f2c2))
                            .text_size(px(10. * zoom.min(1.5)))
                            .child("✓ Picked"),
                    )
                })
                .children(pin);
            let element_id = frame.id.clone();
            let on_element: sheet::OnElement = {
                let entity = cx.entity();
                Rc::new(move |pick, window, cx| {
                    let id = element_id.clone();
                    let shift = window.modifiers().shift;
                    entity.update(cx, |this, cx| {
                        // A click on a design starts on the canvas, not in a field.
                        this.focus.focus(window);
                        let node = match &pick {
                            Pick::Node(node) if !shift => Some(node.clone()),
                            _ => None,
                        };
                        this.select(id.clone(), Some(pick), shift, cx);
                        if let Some(node) = node {
                            this.begin_node_drag(id, node, window.mouse_position());
                        }
                    });
                })
            };
            let width = FRAME_W as f32 * zoom;
            let laid = self.laid_out(frame, window);
            let page = laid.as_ref().map(|laid| (laid.w, laid.h));
            let height = (frame.height_for(page) - TAG_H) as f32 * zoom;
            let still = sheet::still(frame, window, cx);
            let sheet = sheet::render(
                SheetSpec {
                    frame,
                    repr: self.repr,
                    alternative,
                    scale: zoom,
                    width,
                    height,
                    mode: Mode::Edit,
                    picked: is_selected.then_some(self.layer),
                    picture: still.as_ref().or_else(|| self.images.get(&frame.image)),
                    art: laid.as_ref().map(|laid| SheetArt {
                        laid,
                        tokens: &self.tokens,
                        images: &self.images,
                        selected: if is_selected {
                            self.node.as_deref()
                        } else {
                            None
                        },
                    }),
                    key: &format!("canvas-{}", frame.id),
                },
                (!isolated).then_some(on_element),
            );
            // A view with design tickets waiting glows, with what waits under
            // it; on an isolated canvas the chosen (or approved) proposal is
            // outlined, with its place and its next step under it.
            let (highlighted, chosen, under) = match doc {
                Board::App { tickets } => {
                    let waiting = tickets::on_view(tickets, &frame.id);
                    let highlighted = !is_selected && !waiting.is_empty();
                    (
                        highlighted,
                        false,
                        Self::render_view_label(&waiting, &frame.id, zoom, cx),
                    )
                }
                Board::Isolated { ticket } => {
                    // The choice attaches to the whole proposal: its first
                    // frame carries the button, every frame shows the outline.
                    let slot = tickets::slot_of(canvas_doc, &frame.id);
                    let key = slot
                        .as_ref()
                        .map_or_else(|| frame.id.clone(), |slot| slot.key.clone());
                    let choice = tickets::choice(ticket, &key);
                    let under =
                        Self::render_proposal_choice(&key, slot, choice, approving, zoom, cx);
                    (false, choice.primary, Some(under))
                }
            };
            let screen = div()
                .relative()
                .when(is_selected, |el| {
                    el.border_2()
                        .border_color(color(palette::SELECTED))
                        .m(px(-2.))
                })
                .when(chosen, |el| {
                    el.border_2().border_color(color(base.accent)).m(px(-2.))
                })
                .when(highlighted, |el| {
                    el.border_2()
                        .border_color(color(base.amber))
                        .m(px(-2.))
                        .shadow(vec![gpui::BoxShadow {
                            color: gpui::rgba((base.amber << 8) | 0x40).into(),
                            offset: gpui::point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(4. * zoom.min(1.5)),
                        }])
                })
                .child(sheet);
            board = board.child(
                div()
                    .absolute()
                    .left(px(left as f32))
                    .top(px(top as f32))
                    .w(px(width))
                    .child(tag)
                    .child(screen)
                    .children(under),
            );
        }

        // Each link's action label, over everything, while it can be read.
        if zoom >= 0.45 {
            let label_zoom = zoom.min(1.4);
            for (route, label, _) in &routes {
                if label.is_empty() {
                    continue;
                }
                let (x, y) = view.to_screen(route.label_at.0, route.label_at.1);
                board = board.child(
                    div()
                        .absolute()
                        .left(px(x as f32 - 60. * label_zoom))
                        .top(px(y as f32 - 8. * label_zoom))
                        .w(px(120. * label_zoom))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(4. * label_zoom))
                                .rounded(px(3. * label_zoom))
                                .bg(color(0x151b25))
                                .text_size(px(10. * label_zoom))
                                .text_color(color(ground::LABEL))
                                .child(label.clone()),
                        ),
                );
            }
        }

        if canvas_doc.rooms.is_empty() {
            board = match doc {
                Board::App { .. } if loaded => board.child(self.render_empty(cx)),
                Board::App { .. } => board,
                Board::Isolated { .. } => board.child(render_isolated_empty(loaded)),
            };
        }

        let has_rooms = !canvas_doc.rooms.is_empty() && !isolated;
        board
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .left(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(color(base.line))
                            .bg(color(0x14171c))
                            .text_size(text::control())
                            .text_color(color(0xc9d0db))
                            .child(match doc {
                                Board::App { .. } => where_label(canvas_doc),
                                Board::Isolated { .. } => tickets::isolated_where(canvas_doc),
                            }),
                    )
                    // Temporary, until discovery's quality is right: redo it from scratch.
                    .when(has_rooms, |el| {
                        el.child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Button::new("canvas-redo-discovery", model::REDO_DISCOVERY)
                                        .pending(self.starting_agent || self.busy)
                                        .tooltip_text(model::REDO_DISCOVERY_HINT)
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.redo_discovery(window, cx)
                                            },
                                        )),
                                ),
                        )
                    }),
            )
            .child(self.render_hud(window, cx))
            .children(self.probe.as_ref().map(Probe::finish))
            .into_any_element()
    }

    fn render_hud(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let zoom = format!("{}%", (self.viewport.zoom * 100.).round());
        let tool = |id: &'static str, label: &'static str, tip: &'static str, active: bool| {
            let button = Button::new(id, label).tooltip_text(tip);
            if active {
                button.accent()
            } else {
                button
            }
        };
        div()
            .absolute()
            .bottom(px(13.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .p(px(5.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(color(0x343944))
                    .bg(color(base.panel))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        tool("canvas-select-tool", "↖", "Select (V)", !self.hand).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.hand = false;
                                cx.notify()
                            }),
                        ),
                    )
                    .child(
                        tool("canvas-hand-tool", "✋", "Pan (H or hold Space)", self.hand)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.hand = true;
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("canvas-zoom-out", "−")
                            .tooltip_text("Zoom out")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.zoom_by(ZOOM_OUT, None, cx)
                            })),
                    )
                    .child(
                        Button::new("canvas-fit", zoom)
                            .tooltip_text("Fit all (0)")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.fit(cx))),
                    )
                    .child(
                        Button::new("canvas-zoom-in", "＋")
                            .tooltip_text("Zoom in")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.zoom_by(ZOOM_IN, None, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_empty(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(420.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(text::heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme().base.text))
                            .flex()
                            .justify_center()
                            .child(model::EMPTY_TITLE),
                    )
                    .child(EmptyNote::new(model::EMPTY_BODY))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .justify_center()
                            .child(
                                Button::new("canvas-discover", model::DISCOVER)
                                    .primary()
                                    .pending(self.starting_agent)
                                    .tooltip_text(model::DISCOVER_HINT)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.discover(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("canvas-empty-agent", "Ask the design agent").on_click(
                                    cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.set_tab(super::model::CanvasTab::Agent, window, cx)
                                    }),
                                ),
                            )
                            .child(Button::new("canvas-empty-frame", "＋ Frame").on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.add_frame(cx)),
                            )),
                    ),
            )
            .into_any_element()
    }
}

/// An isolated canvas with no rounds yet: it is opening, or the design
/// agent has not drafted round 1.
fn render_isolated_empty(loaded: bool) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(div().w(px(420.)).child(EmptyNote::new(if loaded {
            tickets::NO_ROUNDS
        } else {
            tickets::OPENING_CANVAS
        })))
        .into_any_element()
}

/// The world rectangle a link's path (with its curves' handles) stays inside.
fn route_bounds(route: &model::Connector) -> Rect {
    let point = |(x, y): (f64, f64)| Rect::new(x, y, x, y);
    let mut rect = point(route.start);
    for segment in &route.segments {
        rect = match *segment {
            Segment::Line(to) => rect.union(point(to)),
            Segment::Cubic { ctrl_a, ctrl_b, to } => rect
                .union(point(ctrl_a))
                .union(point(ctrl_b))
                .union(point(to)),
        };
    }
    // An arrowhead or the start dot reaches a little past the path.
    rect.inflate(8.)
}

/// The label in the canvas's corner.
fn where_label(canvas: &Canvas) -> String {
    let proposals = canvas.rooms.iter().filter(|room| !room.is_app()).count();
    match (canvas.app_room().is_some(), proposals) {
        (_, 0) if canvas.rooms.is_empty() => "Canvas · Empty".to_owned(),
        (true, 0) => "Canvas · The app".to_owned(),
        (false, n) => format!("Canvas · {n} proposal{}", if n == 1 { "" } else { "s" }),
        (true, n) => format!(
            "Canvas · The app and {n} proposal{}",
            if n == 1 { "" } else { "s" }
        ),
    }
}
