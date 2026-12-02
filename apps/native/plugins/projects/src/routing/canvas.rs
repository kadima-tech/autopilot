//! The routing node canvas. It is edited the way the workflow canvas is:
//! drag from a step's output to connect it, drop the line on empty canvas to
//! add a step there, right-click to add one, click a step or a line to select
//! it, drag a step to move it, drag the ground to pan, scroll to zoom and
//! press Delete to remove the selection. The inspector beside it keeps the
//! same edits reachable with selects and buttons.

use super::RoutingPanel;
use autopilot_kit::graph_paint::{paint_arrow, paint_dashed};
use autopilot_shared::present::plural;
use autopilot_shared::routing::{kind_of, Node, NodeKind, Policy};
use autopilot_shared::routing_canvas::{
    drop_input, edge_path, hit, node_origin, pending_path, port_position, Hit, NODE_H, NODE_W,
};
use autopilot_shared::viewport::{wheel_zoom, Viewport, ZoomRange};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button, Select};
use gpui::{
    canvas, div, point, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    ScrollDelta, ScrollWheelEvent, SharedString, Window,
};

const VIEW_H: f32 = 520.;
const ZOOM: ZoomRange = ZoomRange { min: 0.4, max: 1.6 };
const DRAG_SLOP: f64 = 4.;

/// A pointer gesture that began on the canvas.
#[derive(Clone)]
pub(super) enum Drag {
    Pan {
        from: (f64, f64),
        pan: (f64, f64),
    },
    Move {
        id: String,
        from: (f64, f64),
        origin: (f64, f64),
        moved: bool,
    },
    /// A line pulled from an output; `end` is the pointer in canvas units.
    Connect {
        node: String,
        port: String,
        end: (f64, f64),
    },
}

impl Drag {
    pub(super) fn connect(node: &str, port: &str, end: (f64, f64)) -> Self {
        Drag::Connect { node: node.to_owned(), port: port.to_owned(), end }
    }
}

/// The list of steps to add, opened by a right-click or by dropping a line on
/// empty canvas (then `from` is the output the new step connects to).
#[derive(Clone)]
pub(super) struct AddMenu {
    local: (f64, f64),
    world: (f64, f64),
    from: Option<(String, String)>,
}

fn summary(node: &Node, kind: Option<&NodeKind>) -> String {
    let Some(kind) = kind else {
        return "Unknown node kind".to_owned();
    };
    match kind.id.as_str() {
        "input.context" => "prompt + task attributes".to_owned(),
        "condition.match" => {
            let attribute = node
                .config
                .get("attribute")
                .and_then(|value| value.as_str())
                .unwrap_or("attribute");
            let operator = node
                .config
                .get("operator")
                .and_then(|value| value.as_str())
                .unwrap_or("equals");
            let value = node
                .config
                .get("value")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            format!("{attribute} {operator} \"{value}\"")
        }
        "condition.risk" => {
            let risks = node
                .config
                .get("risks")
                .and_then(|value| value.as_array())
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|value| value.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            format!("risk is {risks}")
        }
        "select.jev" => {
            let eligible = node
                .config
                .get("eligible")
                .and_then(|value| value.as_array())
                .map(|values| values.len())
                .unwrap_or(0);
            format!("{eligible} eligible model{}", plural(eligible))
        }
        "model.fallback" => node
            .config
            .get("model")
            .and_then(|value| value.as_str())
            .unwrap_or("No model chosen")
            .to_owned(),
        "model.target" => "resolves the selected model".to_owned(),
        _ => kind.description.clone(),
    }
}

/// One line as painted.
struct Line {
    points: Vec<(f64, f64)>,
    label: String,
    selected: bool,
    provisional: bool,
}

impl RoutingPanel {
    fn local(&self, position: Point<Pixels>) -> Option<(f64, f64)> {
        let origin = self.canvas_bounds.get()?.origin;
        Some((
            f32::from(position.x - origin.x) as f64,
            f32::from(position.y - origin.y) as f64,
        ))
    }

    fn view_size(&self) -> (f64, f64) {
        self.canvas_bounds
            .get()
            .map(|bounds| {
                (
                    f32::from(bounds.size.width) as f64,
                    f32::from(bounds.size.height) as f64,
                )
            })
            .unwrap_or((900., VIEW_H as f64))
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = &self.draft else {
            return;
        };
        let (width, height) = self.view_size();
        let zoom = policy.fit_zoom(width - 60.0, height - 60.0);
        let (min_x, min_y, _, _) = policy.bounds();
        self.viewport = Viewport {
            zoom,
            pan: (30.0 - min_x * zoom, 30.0 - min_y * zoom),
        };
        cx.notify();
    }

    fn zoom_to(&mut self, zoom: f64, cx: &mut Context<Self>) {
        let (width, height) = self.view_size();
        self.viewport
            .zoom_at(zoom, (width / 2.0, height / 2.0), ZOOM);
        cx.notify();
    }

    fn select_edge(&mut self, id: Option<String>) {
        self.selected_edge = id;
        self.connect_from = None;
        self.connect_target = None;
        self.connect_to = None;
    }

    fn pointer_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.canvas_focus);
        self.menu = None;
        let (Some(local), Some(policy)) = (self.local(event.position), self.draft.as_ref()) else {
            return;
        };
        let world = self.viewport.to_world(local.0, local.1);
        match hit(policy, &self.kinds, world.0, world.1) {
            Hit::OutPort { node, port } => {
                self.select_node(node.clone(), cx);
                self.drag = Some(Drag::Connect {
                    node,
                    port,
                    end: world,
                });
            }
            Hit::Node(id) => {
                let origin = policy
                    .node(&id)
                    .map(|node| (node.position.x, node.position.y))
                    .unwrap_or_default();
                self.select_node(id.clone(), cx);
                self.drag = Some(Drag::Move {
                    id,
                    from: local,
                    origin,
                    moved: false,
                });
            }
            Hit::Edge(id) => {
                self.selected_node = None;
                self.select_edge(Some(id));
            }
            Hit::Canvas => {
                self.selected_node = None;
                self.select_edge(None);
                self.drag = Some(Drag::Pan {
                    from: local,
                    pan: self.viewport.pan,
                });
            }
        }
        cx.notify();
    }

    fn pointer_right(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.focus(&self.canvas_focus);
        let Some(local) = self.local(event.position) else {
            return;
        };
        let world = self.viewport.to_world(local.0, local.1);
        self.drag = None;
        self.menu = Some(AddMenu {
            local,
            world,
            from: None,
        });
        cx.notify();
    }

    fn pointer_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(local), Some(drag)) = (self.local(event.position), self.drag.clone()) else {
            return;
        };
        let zoom = self.viewport.zoom.max(f64::EPSILON);
        match drag {
            Drag::Pan { from, pan } => {
                self.viewport.pan = (pan.0 + local.0 - from.0, pan.1 + local.1 - from.1);
            }
            Drag::Move {
                id, from, origin, ..
            } => {
                let (dx, dy) = ((local.0 - from.0) / zoom, (local.1 - from.1) / zoom);
                if let Some(Drag::Move { moved, .. }) = self.drag.as_mut() {
                    *moved = *moved || dx * dx + dy * dy > DRAG_SLOP * DRAG_SLOP;
                }
                if let Some(policy) = self.draft.as_mut() {
                    policy.set_position(&id, origin.0 + dx, origin.1 + dy);
                }
            }
            Drag::Connect { .. } => {
                let world = self.viewport.to_world(local.0, local.1);
                if let Some(Drag::Connect { end, .. }) = self.drag.as_mut() {
                    *end = world;
                }
            }
        }
        cx.notify();
    }

    fn pointer_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        match drag {
            Drag::Move {
                id, origin, moved, ..
            } => {
                if moved {
                    self.reset_reports();
                } else if let Some(policy) = self.draft.as_mut() {
                    // A click, not a drag: the step stays where it was.
                    policy.set_position(&id, origin.0, origin.1);
                }
            }
            Drag::Connect { node, port, .. } => {
                let Some(local) = self.local(event.position) else {
                    return;
                };
                let world = self.viewport.to_world(local.0, local.1);
                let target = self
                    .draft
                    .as_ref()
                    .map(|policy| hit(policy, &self.kinds, world.0, world.1));
                match target.as_ref().and_then(Hit::node_id) {
                    Some(to) if to != node => {
                        let to = to.to_owned();
                        self.connect_ports(&node, &port, &to);
                    }
                    Some(_) => {}
                    // Released on empty canvas: choose a step to create there.
                    None => {
                        self.menu = Some(AddMenu {
                            local,
                            world,
                            from: Some((node, port)),
                        });
                    }
                }
            }
            Drag::Pan { .. } => {}
        }
        cx.notify();
    }

    /// Connect an output to the input of `to` that takes its type, saying why when it cannot.
    fn connect_ports(&mut self, from: &str, port: &str, to: &str) {
        let kinds = self.kinds.clone();
        let Some(policy) = self.draft.as_mut() else {
            return;
        };
        let Some(input) = drop_input(policy, &kinds, from, port, to) else {
            self.status.note = None;
            self.status.error = Some("That step has no input to connect to.".to_owned());
            return;
        };
        match policy.connect(&kinds, from, port, to, &input) {
            Ok(_) => {
                self.status.error = None;
                self.status.note = Some("Connection added.".to_owned());
                self.reset_reports();
            }
            Err(error) => {
                self.status.note = None;
                self.status.error = Some(error);
            }
        }
    }

    /// Add a step of `kind_id` where the menu opened, joined to the line dropped there.
    fn add_at_menu(&mut self, kind_id: &str, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else {
            return;
        };
        let Some(kind) = kind_of(&self.kinds, kind_id).cloned() else {
            return;
        };
        let Some(policy) = self.draft.as_mut() else {
            return;
        };
        let id = policy.add_node_at(&kind, node_origin(menu.world.0, menu.world.1));
        self.selected_node = Some(id.clone());
        self.select_edge(None);
        if let Some((from, port)) = menu.from {
            self.connect_ports(&from, &port, &id);
        }
        self.reset_reports();
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "backspace" | "delete" => {
                cx.stop_propagation();
                self.delete_selection(cx);
            }
            "escape" => {
                self.menu = None;
                self.selected_node = None;
                self.select_edge(None);
                cx.notify();
            }
            _ => {}
        }
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let factor = match event.delta {
            ScrollDelta::Pixels(delta) => wheel_zoom(f32::from(delta.y) as f64, 0.),
            ScrollDelta::Lines(delta) => wheel_zoom(0., delta.y as f64),
        };
        let Some(local) = self.local(event.position) else {
            return;
        };
        self.viewport
            .zoom_at(self.viewport.zoom * factor, local, ZOOM);
        cx.notify();
    }

    fn lines(&self, policy: &Policy) -> Vec<Line> {
        let mut lines: Vec<Line> = policy
            .edges
            .iter()
            .filter_map(|edge| {
                let points = edge_path(policy, &self.kinds, edge)?;
                let from = policy.node(&edge.from_node)?;
                let label = kind_of(&self.kinds, &from.kind)
                    .and_then(|kind| kind.output(&edge.from_port))
                    .map(|port| port.label.clone())
                    .unwrap_or_else(|| edge.from_port.clone());
                let target = policy
                    .node(&edge.to_node)
                    .map(|node| node.label.clone())
                    .unwrap_or_else(|| edge.to_node.clone());
                Some(Line {
                    points,
                    label: format!("{label} → {target}"),
                    selected: self.selected_edge.as_deref() == Some(edge.id.as_str()),
                    provisional: false,
                })
            })
            .collect();
        let pending = match (&self.drag, &self.menu) {
            (Some(Drag::Connect { node, port, end }), _) => Some((node, port, *end)),
            // A line dropped on empty canvas stays drawn while its step is chosen.
            (
                _,
                Some(AddMenu {
                    from: Some((node, port)),
                    world,
                    ..
                }),
            ) => Some((node, port, *world)),
            _ => None,
        };
        if let Some((node, port, end)) = pending {
            if let Some(points) = pending_path(policy, &self.kinds, node, port, end) {
                lines.push(Line {
                    points,
                    label: String::new(),
                    selected: false,
                    provisional: true,
                });
            }
        }
        lines
    }

    pub(super) fn render_canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let Some(policy) = self.draft.clone() else {
            return div().into_any_element();
        };
        let kinds = self.kinds.clone();
        let view = self.viewport;
        let zoom = view.zoom;
        let selected = self.selected_node.clone();
        let lines = self.lines(&policy);

        /* Toolbar ------------------------------------------------------ */
        let kind_labels: Vec<String> = kinds.iter().map(|kind| kind.label.clone()).collect();
        let kind_ids: Vec<String> = kinds.iter().map(|kind| kind.id.clone()).collect();
        let kind_select = Select::new("routing-add-kind")
            .options(kind_labels)
            .selected(None)
            .placeholder("+ Add step…")
            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(kind) = kind_ids.get(*ix) {
                    this.add_node(kind, cx);
                }
            }));
        let toolbar =
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(5.))
                .child(div().w(px(170.)).child(kind_select))
                .child(Button::new("routing-zoom-out", "−").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        let zoom = this.viewport.zoom - 0.1;
                        this.zoom_to(zoom, cx)
                    },
                )))
                .child(hint_text(format!("{}%", (zoom * 100.0).round() as i32)))
                .child(Button::new("routing-zoom-in", "+").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        let zoom = this.viewport.zoom + 0.1;
                        this.zoom_to(zoom, cx)
                    },
                )))
                .child(
                    Button::new("routing-fit", "Fit")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.fit(cx))),
                )
                .child(div().flex_1())
                .child(hint_text(
                    "Drag from an output to connect · right-click to add · Delete removes the selection.",
                ));

        /* Lines -------------------------------------------------------- */
        let paint_lines: Vec<(Vec<(f64, f64)>, bool, bool)> = lines
            .iter()
            .map(|line| (line.points.clone(), line.selected, line.provisional))
            .collect();
        let bounds_cell = self.canvas_bounds.clone();
        let (ink, selected_ink, pending_ink): (gpui::Hsla, gpui::Hsla, gpui::Hsla) = (
            color(base.accent_dim).into(),
            color(base.accent).into(),
            color(base.amber).into(),
        );
        let ground = canvas(
            move |bounds, _, _| bounds_cell.set(Some(bounds)),
            move |bounds, _, window, _| {
                for (points, is_selected, provisional) in &paint_lines {
                    let points: Vec<Point<Pixels>> = points
                        .iter()
                        .map(|(x, y)| {
                            let (sx, sy) = view.to_screen(*x, *y);
                            point(bounds.left() + px(sx as f32), bounds.top() + px(sy as f32))
                        })
                        .collect();
                    let line_ink = if *provisional {
                        pending_ink
                    } else if *is_selected {
                        selected_ink
                    } else {
                        ink
                    };
                    let width = px(if *is_selected {
                        2.4
                    } else if *provisional {
                        1.2
                    } else {
                        1.6
                    });
                    if *provisional {
                        paint_dashed(window, &points, width, line_ink);
                        continue;
                    }
                    let mut path = PathBuilder::stroke(width);
                    path.move_to(points[0]);
                    for next in &points[1..] {
                        path.line_to(*next);
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, line_ink);
                    }
                    paint_arrow(window, &points, line_ink);
                }
            },
        )
        .absolute()
        .size_full();

        let mut viewport = div()
            .id("routing-canvas-viewport")
            .relative()
            .w_full()
            .h(px(VIEW_H))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.bg))
            .overflow_hidden()
            .track_focus(&self.canvas_focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pointer_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::pointer_right))
            .on_mouse_move(cx.listener(Self::pointer_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::pointer_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::pointer_up))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .child(ground);

        if policy.nodes.is_empty() {
            viewport = viewport.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(text::heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Start with Context / input"),
                    )
                    .child(hint_text(
                        "Add the input step, then a condition or the Jev selector, a model target and a fallback.",
                    ))
                    .child(
                        Button::new("routing-empty-add", "Add Context / input")
                            .primary()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.add_node("input.context", cx)
                            })),
                    ),
            );
        }

        /* Steps and line labels ---------------------------------------- */
        for node in &policy.nodes {
            let kind = kind_of(&kinds, &node.kind);
            let is_selected = selected.as_deref() == Some(node.id.as_str());
            viewport = viewport.child(node_card(node, kind, view, is_selected));
        }
        if zoom >= 0.55 {
            for line in lines.iter().filter(|line| !line.provisional) {
                let (first, last) = (line.points[0], line.points[line.points.len() - 1]);
                let (sx, sy) = view.to_screen((first.0 + last.0) / 2.0, (first.1 + last.1) / 2.0);
                viewport = viewport.child(
                    div()
                        .absolute()
                        .left(px(sx as f32))
                        .top(px(sy as f32))
                        .px(px(3.))
                        .rounded(px(3.))
                        .bg(color(base.bg))
                        .text_size(px((8.5 * zoom) as f32))
                        .text_color(color(base.faint))
                        .child(line.label.clone()),
                );
            }
        }
        let menu = self.add_menu(cx);

        let inspector = self.render_inspector(cx);
        div()
            .flex()
            .gap(px(10.))
            .items_start()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(toolbar)
                    .child(div().relative().child(viewport).children(menu)),
            )
            .child(
                div()
                    .w(px(330.))
                    .flex_none()
                    .max_h(px(VIEW_H + 40.))
                    .id("routing-inspector-scroll")
                    .overflow_y_scroll()
                    .child(inspector),
            )
            .into_any_element()
    }

    /// The list of steps to add at the pointer, over a backdrop that closes it.
    fn add_menu(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(menu) = self.menu.clone() else {
            return Vec::new();
        };
        let base = theme().base;
        let (width, height) = self.view_size();
        let close =
            |this: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.menu = None;
                cx.stop_propagation();
                cx.notify();
            };
        let backdrop = div()
            .id("routing-menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(close))
            .on_mouse_down(MouseButton::Right, cx.listener(close));
        let title = if menu.from.is_some() {
            "Add a step connected to this output"
        } else {
            "Add a step"
        };
        let mut rows = div()
            .flex()
            .flex_col()
            .py(px(4.))
            .child(div().px(px(10.)).py(px(4.)).child(hint_text(title)));
        for kind in self.kinds.clone() {
            let id = kind.id.clone();
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("routing-menu-{}", kind.id)))
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(text::control())
                    .text_color(color(base.text))
                    .cursor_pointer()
                    .hover(move |style| style.bg(color(base.panel_3)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.add_at_menu(&id, cx);
                        }),
                    )
                    .child(kind.label.clone()),
            );
        }
        let left = menu.local.0.clamp(8., (width - 240.).max(8.));
        let top = menu.local.1.clamp(8., (height - 300.).max(8.));
        let panel = div()
            .id("routing-menu")
            .occlude()
            .absolute()
            .left(px(left as f32))
            .top(px(top as f32))
            .w(px(228.))
            .max_h(px(360.))
            .overflow_y_scroll()
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(rows);
        vec![backdrop.into_any_element(), panel.into_any_element()]
    }
}

/// A step's card with a dot for each port on its sides, as the workflow canvas draws its nodes.
fn node_card(
    node: &Node,
    kind: Option<&NodeKind>,
    view: Viewport,
    is_selected: bool,
) -> AnyElement {
    let base = theme().base;
    let zoom = view.zoom;
    let (left, top) = view.to_screen(node.position.x, node.position.y);
    let kind_label = kind
        .map(|kind| kind.label.clone())
        .unwrap_or_else(|| node.kind.clone());
    let mut card = div()
        .absolute()
        .left(px(left as f32))
        .top(px(top as f32))
        .w(px((NODE_W * zoom) as f32))
        .h(px((NODE_H * zoom) as f32))
        .overflow_hidden()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px((3.0 * zoom) as f32))
        .px(px((64.0 * zoom) as f32))
        .rounded(px((8.0 * zoom) as f32))
        .border_1()
        .border_color(color(if is_selected { base.accent } else { base.line }))
        .bg(color(if is_selected {
            base.panel_3
        } else {
            base.panel_2
        }))
        .child(
            div()
                .text_size(px((12.0 * zoom) as f32))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.text))
                .child(node.label.clone()),
        )
        .child(
            div()
                .text_size(px((9.5 * zoom) as f32))
                .text_color(color(base.faint))
                .child(kind_label.to_uppercase()),
        )
        .child(
            div()
                .text_size(px((10.5 * zoom) as f32))
                .line_height(px((14.0 * zoom) as f32))
                .text_color(color(base.dim))
                .child(summary(node, kind)),
        );
    let mut dots: Vec<AnyElement> = Vec::new();
    if let Some(kind) = kind {
        let kinds = std::slice::from_ref(kind);
        for (ports, output) in [(&kind.inputs, false), (&kind.outputs, true)] {
            for port in ports {
                let Some((x, y)) = port_position(kinds, node, &port.id, output) else {
                    continue;
                };
                let (sx, sy) = view.to_screen(x, y);
                let dot = px((10.0 * zoom.max(0.7)) as f32);
                let (cx_, cy_) = (sx as f32 - left as f32, sy as f32 - top as f32);
                let label = div()
                    .absolute()
                    .top(px(cy_ - 6.0 * zoom as f32))
                    .max_w(px((56.0 * zoom) as f32))
                    .text_size(px((9.0 * zoom) as f32))
                    .line_height(px((10.0 * zoom) as f32))
                    .text_color(color(base.dim))
                    .child(port.label.clone());
                let label = if output {
                    label.right(px((8.0 * zoom) as f32)).text_right()
                } else {
                    label.left(px((8.0 * zoom) as f32))
                };
                dots.push(label.into_any_element());
                dots.push(
                    div()
                        .absolute()
                        .left(px(cx_ - f32::from(dot) / 2.0))
                        .top(px(cy_ - f32::from(dot) / 2.0))
                        .w(dot)
                        .h(dot)
                        .rounded_full()
                        .bg(color(if output { base.accent } else { base.line }))
                        .border_1()
                        .border_color(color(base.bg))
                        .into_any_element(),
                );
            }
        }
    }
    card = card.children(dots);
    card.into_any_element()
}
