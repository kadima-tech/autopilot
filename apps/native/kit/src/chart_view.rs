use crate::graph_paint::{paint_arrow, paint_dashed};
use autopilot_shared::stategraph::{
    ChartChange, EdgeStyle, Placed, PlacedEdge, PlacedNode, NODE_HEIGHT,
};
use autopilot_ui::theme::{color, text, theme, translucent};
use gpui::{
    canvas, div, point, prelude::*, px, AnyElement, Div, FontWeight, Hsla, PathBuilder, Pixels,
    Point, Stateful,
};

pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 2.0;
pub const ZOOM_STEP: f32 = 0.25;

pub fn zoomed(current: f32, delta: f32) -> f32 {
    (current + delta).clamp(ZOOM_MIN, ZOOM_MAX)
}

fn change_ink(change: ChartChange) -> Option<u32> {
    let base = theme().base;
    match change {
        ChartChange::Same => None,
        ChartChange::Added => Some(base.green),
        ChartChange::Changed => Some(base.amber),
        ChartChange::Removed => Some(base.red),
    }
}

/// The border a state is drawn with: what the contribution did to it, else what breaks in it.
fn node_ink(node: &PlacedNode) -> (u32, f32) {
    let base = theme().base;
    let has = |mark: &str| node.marks.iter().any(|m| m == mark);
    if has("breaks") || has("sorry") || has("error") {
        (base.red, 2.5)
    } else if has("mayBreak") || has("axiom") || has("native") {
        (base.amber, 2.5)
    } else if let Some(ink) = change_ink(node.change) {
        (ink, 2.0)
    } else if has("bugPath") || has("target") {
        (base.accent, 2.0)
    } else {
        (base.line, 1.0)
    }
}

fn hsla(hex: u32) -> Hsla {
    color(hex).into()
}

fn node_card(node: &PlacedNode, zoom: f32) -> AnyElement {
    let base = theme().base;
    let (ink, width) = node_ink(node);
    let fill = match change_ink(node.change) {
        Some(tint) => translucent((tint << 8) | 0x24),
        None => color(base.panel_2),
    };
    let removed = node.change == ChartChange::Removed;
    div()
        .absolute()
        .left(px(node.x * zoom))
        .top(px(node.y * zoom))
        .w(px(node.width * zoom))
        .h(px(NODE_HEIGHT * zoom))
        .px(px(6. * zoom))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(px(8. * zoom))
        .border(px(width * zoom))
        .border_color(color(ink))
        .when(removed, |el| el.border_dashed())
        .bg(fill)
        .text_size(px(12. * zoom))
        .line_height(px(15. * zoom))
        .text_center()
        .text_color(color(if removed { base.dim } else { base.text }))
        .when(node.start, |el| el.font_weight(FontWeight::SEMIBOLD))
        .child(node.label.replace('\n', " · "))
        .into_any_element()
}

fn edge_label(edge: &PlacedEdge, zoom: f32) -> Option<AnyElement> {
    let label = edge.label.clone()?;
    let base = theme().base;
    let middle = edge.points.len() / 2;
    let ((x0, y0), (x1, y1)) = (edge.points[middle - 1], edge.points[middle]);
    let along = if edge.points.len() == 2 { 0.68 } else { 0.5 };
    let (x, y) = (x0 + (x1 - x0) * along, y0 + (y1 - y0) * along);
    let ink = change_ink(edge.change).unwrap_or(base.dim);
    Some(
        div()
            .absolute()
            .left(px(x * zoom + 5.))
            .top(px(y * zoom - 8. * zoom))
            .px(px(4.))
            .rounded(px(3.))
            .bg(color(base.bg))
            .text_size(px(10.5 * zoom))
            .line_height(px(13. * zoom))
            .text_color(color(ink))
            .max_w(px(190. * zoom))
            .child(label)
            .into_any_element(),
    )
}

fn paint_edge(window: &mut gpui::Window, origin: Point<Pixels>, edge: &PlacedEdge, zoom: f32) {
    let base = theme().base;
    let ink = hsla(change_ink(edge.change).unwrap_or(base.faint));
    let points: Vec<Point<Pixels>> = edge
        .points
        .iter()
        .map(|&(x, y)| point(origin.x + px(x * zoom), origin.y + px(y * zoom)))
        .collect();
    let width = px(match edge.style {
        EdgeStyle::Thick => 2.6,
        _ => 1.5,
    });
    if edge.style == EdgeStyle::Dotted || edge.change == ChartChange::Removed {
        paint_dashed(window, &points, width, ink);
    } else {
        let mut path = PathBuilder::stroke(width);
        path.move_to(points[0]);
        for next in &points[1..] {
            path.line_to(*next);
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
    }
    paint_arrow(window, &points, ink);
}

/// A laid-out chart: groups behind, arrows, then states, in a pane the reader scrolls to pan.
pub fn chart_view(id: &'static str, placed: &Placed, zoom: f32) -> Stateful<Div> {
    let base = theme().base;
    let edges = placed.edges.clone();
    let arrows = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for edge in &edges {
                paint_edge(window, bounds.origin, edge, zoom);
            }
        },
    )
    .absolute()
    .size_full();
    let surface = div()
        .relative()
        .w(px(placed.width * zoom))
        .h(px(placed.height * zoom))
        .child(
            div()
                .absolute()
                .size_full()
                .children(placed.groups.iter().map(|group| {
                    let ink = change_ink(group.change).unwrap_or(base.line);
                    div()
                        .absolute()
                        .left(px(group.x * zoom))
                        .top(px(group.y * zoom))
                        .w(px(group.width * zoom))
                        .h(px(group.height * zoom))
                        .rounded(px(10. * zoom))
                        .border_1()
                        .border_dashed()
                        .border_color(color(ink))
                        .px(px(8.))
                        .text_size(px(10.5 * zoom))
                        .text_color(color(base.faint))
                        .child(group.label.clone())
                        .into_any_element()
                })),
        )
        .child(arrows)
        .children(placed.nodes.iter().map(|node| node_card(node, zoom)))
        .children(placed.edges.iter().filter_map(|edge| edge_label(edge, zoom)));
    div()
        .id(id)
        .min_h(px(240.))
        .max_h(px(640.))
        .overflow_scroll()
        .rounded(px(8.))
        .border_1()
        .border_color(color(base.line_soft))
        .bg(color(base.bg))
        .text_size(text::small())
        .child(surface)
}
