//! The routing-only node canvas: absolute node cards over painted edges, with
//! zoom, Fit, pan, add/select/move and the step inspector beside it.
//!
//! Pointer authoring (drag to move, click to select) is mirrored by keyboard
//! controls in the inspector and the ordered form. Connections are made from
//! the inspector with selects, so the whole graph is reachable without a
//! pointer.

use super::RoutingPanel;
use autopilot_shared::routing::{Node, NodeKind, Policy};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button, Select};
use gpui::{
    div, point, prelude::*, px, AnyElement, ClickEvent, Context, DragMoveEvent, FontWeight,
    PathBuilder, SharedString, Window,
};

const VIEW_W: f32 = 940.;
const VIEW_H: f32 = 520.;
const NODE_W: f64 = 210.;
const NODE_H: f64 = 132.;

#[derive(Debug, Clone)]
struct NodeDrag {
    node_id: String,
    offset_x: f64,
    offset_y: f64,
}

impl Render for NodeDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .w(px(180.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(7.))
            .border_1()
            .border_color(color(base.accent))
            .bg(color(base.panel_3))
            .text_size(text::control())
            .child("Move step")
    }
}

fn node_height(_node: &Node) -> f64 {
    NODE_H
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
            format!(
                "{eligible} eligible model{}",
                if eligible == 1 { "" } else { "s" }
            )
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

impl RoutingPanel {
    fn pan_by(&mut self, dx: f64, dy: f64, cx: &mut Context<Self>) {
        self.pan = (self.pan.0 + dx, self.pan.1 + dy);
        cx.notify();
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = &self.draft else {
            return;
        };
        let zoom = policy.fit_zoom(VIEW_W as f64 - 60.0, VIEW_H as f64 - 60.0);
        let (min_x, min_y, _, _) = policy.bounds();
        self.zoom = zoom;
        self.pan = (30.0 - min_x * zoom, 30.0 - min_y * zoom);
        cx.notify();
    }

    fn zoom_to(&mut self, zoom: f64, cx: &mut Context<Self>) {
        self.zoom = zoom.clamp(0.4, 1.6);
        cx.notify();
    }

    fn edge_geometry(policy: &Policy, kinds: &[NodeKind]) -> Vec<(f64, f64, f64, f64, String)> {
        let mut out = Vec::new();
        for edge in &policy.edges {
            let (Some(from), Some(to)) = (policy.node(&edge.from_node), policy.node(&edge.to_node))
            else {
                continue;
            };
            let from_kind = kinds.iter().find(|kind| kind.id == from.kind);
            let to_kind = kinds.iter().find(|kind| kind.id == to.kind);
            let from_index = from_kind
                .and_then(|kind| {
                    kind.outputs
                        .iter()
                        .position(|port| port.id == edge.from_port)
                })
                .unwrap_or(0);
            let to_index = to_kind
                .and_then(|kind| kind.inputs.iter().position(|port| port.id == edge.to_port))
                .unwrap_or(0);
            let from_count = from_kind.map(|kind| kind.outputs.len().max(1)).unwrap_or(1);
            let to_count = to_kind.map(|kind| kind.inputs.len().max(1)).unwrap_or(1);
            let x1 = from.position.x + NODE_W;
            let y1 = from.position.y
                + node_height(from) * ((from_index + 1) as f64) / ((from_count + 1) as f64);
            let x2 = to.position.x;
            let y2 =
                to.position.y + node_height(to) * ((to_index + 1) as f64) / ((to_count + 1) as f64);
            let label = from_kind
                .and_then(|kind| kind.outputs.iter().find(|port| port.id == edge.from_port))
                .map(|port| port.label.clone())
                .unwrap_or_else(|| edge.from_port.clone());
            out.push((x1, y1, x2, y2, label));
        }
        out
    }

    pub(super) fn render_canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let Some(policy) = self.draft.clone() else {
            return div().into_any_element();
        };
        let kinds = self.kinds.clone();
        let zoom = self.zoom;
        let pan = self.pan;
        let selected = self.selected_node.clone();
        let edges = Self::edge_geometry(&policy, &kinds);
        let edge_targets: Vec<String> = policy
            .edges
            .iter()
            .map(|edge| {
                policy
                    .node(&edge.to_node)
                    .map(|node| node.label.clone())
                    .unwrap_or_else(|| edge.to_node.clone())
            })
            .collect();

        let pan_hint = hint_text(
            "Drag a step to move it · click to inspect · keyboard controls in the inspector.",
        );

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
                        let zoom = this.zoom - 0.1;
                        this.zoom_to(zoom, cx)
                    },
                )))
                .child(hint_text(format!("{}%", (zoom * 100.0).round() as i32)))
                .child(Button::new("routing-zoom-in", "+").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        let zoom = this.zoom + 0.1;
                        this.zoom_to(zoom, cx)
                    },
                )))
                .child(
                    Button::new("routing-fit", "Fit")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.fit(cx))),
                )
                .child(div().w(px(1.)).h(px(18.)).bg(color(base.line_soft)))
                .child(hint_text("Pan"))
                .child(Button::new("routing-pan-left", "←").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.pan_by(60.0, 0.0, cx)),
                ))
                .child(Button::new("routing-pan-up", "↑").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.pan_by(0.0, 60.0, cx)),
                ))
                .child(Button::new("routing-pan-down", "↓").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.pan_by(0.0, -60.0, cx)),
                ))
                .child(Button::new("routing-pan-right", "→").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.pan_by(-60.0, 0.0, cx)),
                ))
                .child(div().flex_1())
                .child(pan_hint);

        /* Edges -------------------------------------------------------- */
        let paint_edges = edges.clone();
        let edge_color = color(base.line);
        let canvas_edges = gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                for (x1, y1, x2, y2, _) in &paint_edges {
                    let start = point(
                        bounds.left() + px((*x1 * zoom as f64 + pan.0) as f32),
                        bounds.top() + px((*y1 * zoom as f64 + pan.1) as f32),
                    );
                    let end = point(
                        bounds.left() + px((*x2 * zoom as f64 + pan.0) as f32),
                        bounds.top() + px((*y2 * zoom as f64 + pan.1) as f32),
                    );
                    let mid = point(
                        px((f32::from(start.x) + f32::from(end.x)) / 2.0),
                        px((f32::from(start.y) + f32::from(end.y)) / 2.0),
                    );
                    let mut path = PathBuilder::stroke(px(1.4));
                    path.move_to(start);
                    path.curve_to(end, mid);
                    if let Ok(path) = path.build() {
                        window.paint_path(path, edge_color);
                    }
                }
            },
        )
        .absolute()
        .inset_0();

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
            .on_drag_move::<NodeDrag>(cx.listener(
                |this, event: &DragMoveEvent<NodeDrag>, _, cx| {
                    let drag = event.drag(cx);
                    let zoom = this.zoom.max(0.4);
                    let local_x = f32::from(event.event.position.x - event.bounds.left()) as f64;
                    let local_y = f32::from(event.event.position.y - event.bounds.top()) as f64;
                    if let Some(policy) = this.draft.as_mut() {
                        policy.set_position(
                            &drag.node_id,
                            local_x / zoom - drag.offset_x,
                            local_y / zoom - drag.offset_y,
                        );
                    }
                    this.reset_reports();
                    cx.notify();
                },
            ))
            .child(canvas_edges);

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

        /* Nodes and edge labels --------------------------------------- */
        let mut node_elements: Vec<AnyElement> = Vec::new();
        for node in &policy.nodes {
            let kind = kinds.iter().find(|kind| kind.id == node.kind);
            let is_selected = selected.as_deref() == Some(node.id.as_str());
            let left = node.position.x * zoom + pan.0;
            let top = node.position.y * zoom + pan.1;
            let width = NODE_W * zoom;
            let height = node_height(node) * zoom;
            let label = node.label.clone();
            let kind_label = kind
                .map(|kind| kind.label.clone())
                .unwrap_or_else(|| node.kind.clone());
            let summary = summary(node, kind);
            let id = node.id.clone();
            let drag_id = id.clone();
            let offset_x = NODE_W / 2.0;
            let offset_y = 24.0;
            let mut card =
                div()
                    .id(SharedString::from(format!("routing-node-{}", id)))
                    .absolute()
                    .left(px(left as f32))
                    .top(px(top as f32))
                    .w(px(width as f32))
                    .min_h(px(height as f32))
                    .flex()
                    .flex_col()
                    .gap(px((3.0 * zoom) as f32))
                    .px(px((9.0 * zoom) as f32))
                    .py(px((8.0 * zoom) as f32))
                    .rounded(px((8.0 * zoom) as f32))
                    .border_1()
                    .border_color(color(if is_selected { base.accent } else { base.line }))
                    .bg(color(if is_selected {
                        base.panel_3
                    } else {
                        base.panel_2
                    }))
                    .cursor_move()
                    .hover(move |el| el.border_color(color(base.accent_dim)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_node(id.clone(), cx)
                    }))
                    .on_drag(
                        NodeDrag {
                            node_id: drag_id,
                            offset_x,
                            offset_y,
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .child(
                        div()
                            .text_size(px((12.0 * zoom) as f32))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child(label),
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
                            .child(summary),
                    );
            if let Some(kind) = kind {
                let mut ports = div()
                    .flex()
                    .flex_col()
                    .gap(px((1.0 * zoom) as f32))
                    .pt(px((2.0 * zoom) as f32));
                for port in &kind.outputs {
                    ports = ports.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px((4.0 * zoom) as f32))
                            .child(
                                div()
                                    .w(px((5.0 * zoom) as f32))
                                    .h(px((5.0 * zoom) as f32))
                                    .rounded_full()
                                    .bg(color(base.accent)),
                            )
                            .child(
                                div()
                                    .text_size(px((9.0 * zoom) as f32))
                                    .text_color(color(base.dim))
                                    .child(format!("{} ›", port.label)),
                            ),
                    );
                }
                for port in &kind.inputs {
                    ports = ports.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px((4.0 * zoom) as f32))
                            .child(
                                div()
                                    .w(px((5.0 * zoom) as f32))
                                    .h(px((5.0 * zoom) as f32))
                                    .rounded_full()
                                    .bg(color(base.line)),
                            )
                            .child(
                                div()
                                    .text_size(px((9.0 * zoom) as f32))
                                    .text_color(color(base.faint))
                                    .child(format!("← {}", port.label)),
                            ),
                    );
                }
                card = card.child(ports);
            }
            node_elements.push(card.into_any_element());
        }
        viewport = viewport.children(node_elements);

        // Edge labels above the nodes' layer, at the curve midpoint.
        for (ix, (x1, y1, x2, _y2, label)) in edges.iter().enumerate() {
            if zoom < 0.55 {
                break;
            }
            let mid_x = (x1 + x2) / 2.0;
            let mid_y = (y1 + _y2) / 2.0;
            let target = edge_targets.get(ix).cloned().unwrap_or_default();
            viewport = viewport.child(
                div()
                    .absolute()
                    .left(px((mid_x * zoom + pan.0) as f32))
                    .top(px((mid_y * zoom + pan.1) as f32))
                    .px(px(3.))
                    .rounded(px(3.))
                    .bg(color(base.panel))
                    .text_size(px((8.5 * zoom) as f32))
                    .text_color(color(base.faint))
                    .child(format!("{label} → {target}")),
            );
        }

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
                    .child(viewport),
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
}
