//! Where every element of a design goes: auto-layout as Figma has it.
//!
//! A box lays its children out in a column, a row, or freely by their x and
//! y, inside its padding and with its gap; `justify` places them along that
//! axis and `align` across it. A size is fixed, hugs the content, or fills
//! the parent's space on that axis (shared between the children that fill
//! along a row or column). In a column whose children are aligned to the
//! start, a child with no width fills it, as a block does on a page. Text
//! wraps at the width it is given, measured by the caller's [`Measure`], so
//! the same layout is drawn at any zoom without laying out again.

use super::{Align, Face, Justify, Kind, Layout, Node, Size, Tokens};
use autopilot_shared::viewport::Rect;

/// How wide a run of text is, set in `face`, in design points.
pub trait Measure {
    fn width(&mut self, text: &str, face: Face) -> f64;
}

/// The screen size of a design whose root gives none: the app's window.
pub const SCREEN: (f64, f64) = (autopilot_shared::canvas_design::DESIGN_WIDTH, autopilot_shared::canvas_design::DESIGN_HEIGHT);

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub width: f64,
}

/// An element's place, relative to its parent's top-left corner, with its
/// children in the same order as the element's (a hidden one is empty).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Boxed {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// A text element's lines, as wrapped.
    pub lines: Vec<Line>,
    pub face: Option<Face>,
    pub children: Vec<Boxed>,
}

fn fixed(size: Size) -> Option<f64> {
    match size {
        Size::Fixed(n) => Some(n),
        _ => None,
    }
}

/// Lay a design out from its root, at the root's size (the screen).
pub fn layout(root: &Node, tokens: &Tokens, measure: &mut dyn Measure) -> Boxed {
    let width = fixed(root.width).unwrap_or(SCREEN.0);
    let height = match root.height {
        Size::Fixed(n) => Some(n),
        // A screen that hugs is as tall as its content, like a scrolling page.
        Size::Hug => None,
        _ => Some(SCREEN.1),
    };
    let mut arrange = Arrange { tokens, measure };
    arrange.node(root, (Some(width), height), Some(width))
}

struct Arrange<'a> {
    tokens: &'a Tokens,
    measure: &'a mut dyn Measure,
}

impl Arrange<'_> {
    /// `given` is the size the parent decided on each axis (a fill or a
    /// stretch); `cap` is the most width there is, where text wraps when
    /// nothing gives it a width.
    fn node(&mut self, node: &Node, given: (Option<f64>, Option<f64>), cap: Option<f64>) -> Boxed {
        if node.hidden {
            return Boxed {
                children: node.children.iter().map(|_| Boxed::default()).collect(),
                ..Boxed::default()
            };
        }
        let own_w = given.0.or(fixed(node.width));
        let own_h = given.1.or(fixed(node.height));
        match node.kind {
            Kind::Text => {
                let face = self.tokens.face(node);
                let lines = wrap(&node.text, face, own_w.or(cap), self.measure);
                let natural = lines.iter().map(|line| line.width).fold(0., f64::max);
                let w = own_w.unwrap_or(match cap {
                    Some(cap) => natural.min(cap),
                    None => natural,
                });
                let h = own_h.unwrap_or(lines.len().max(1) as f64 * face.line_height);
                Boxed {
                    w,
                    h,
                    lines,
                    face: Some(face),
                    ..Boxed::default()
                }
            }
            Kind::Image => {
                let w = own_w.unwrap_or_else(|| own_h.map_or(160., |h| h * 1.5));
                Boxed {
                    w,
                    h: own_h.unwrap_or(w / 1.5),
                    ..Boxed::default()
                }
            }
            Kind::Icon => {
                let side = node.font_size.unwrap_or(20.);
                Boxed {
                    w: own_w.unwrap_or(side),
                    h: own_h.unwrap_or(side),
                    ..Boxed::default()
                }
            }
            Kind::Box => self.container(node, own_w, own_h, cap),
        }
    }

    fn container(
        &mut self,
        node: &Node,
        own_w: Option<f64>,
        own_h: Option<f64>,
        cap: Option<f64>,
    ) -> Boxed {
        let [top, right, bottom, left] = node.padding;
        let (pad_x, pad_y) = (left + right, top + bottom);
        let inner_w = own_w.map(|w| (w - pad_x).max(0.));
        let inner_h = own_h.map(|h| (h - pad_y).max(0.));
        let inner_cap = inner_w.or(cap.map(|c| (c - pad_x).max(0.)));

        if node.layout == Layout::Free {
            let mut children = Vec::with_capacity(node.children.len());
            let (mut content_w, mut content_h) = (0f64, 0f64);
            for child in &node.children {
                let given = (
                    inner_w.filter(|_| child.width == Size::Fill),
                    inner_h.filter(|_| child.height == Size::Fill),
                );
                let mut placed = self.node(child, given, inner_cap);
                placed.x = child.x;
                placed.y = child.y;
                if !child.hidden {
                    content_w = content_w.max(placed.x + placed.w);
                    content_h = content_h.max(placed.y + placed.h);
                }
                children.push(placed);
            }
            return Boxed {
                w: own_w.unwrap_or(content_w),
                h: own_h.unwrap_or(content_h),
                children,
                ..Boxed::default()
            };
        }

        let row = node.layout == Layout::Row;
        let (inner_main, inner_cross) = if row {
            (inner_w, inner_h)
        } else {
            (inner_h, inner_w)
        };
        let main_of = |child: &Node| if row { child.width } else { child.height };
        let cross_of = |child: &Node| if row { child.height } else { child.width };
        // In a column aligned to the start, a child with no width fills it.
        let fills_cross = |child: &Node| match cross_of(child) {
            Size::Fill => true,
            Size::Auto => {
                !row && node.align == Align::Start && matches!(child.kind, Kind::Box | Kind::Text)
            }
            _ => false,
        };
        let child_cap = if row {
            inner_cap
        } else {
            inner_cross.or(inner_cap)
        };
        let given = |main: Option<f64>, cross: Option<f64>| {
            if row {
                (main, cross)
            } else {
                (cross, main)
            }
        };
        let main_size = |b: &Boxed| if row { b.w } else { b.h };
        let cross_size = |b: &Boxed| if row { b.h } else { b.w };

        let visible: Vec<usize> = (0..node.children.len())
            .filter(|&i| !node.children[i].hidden)
            .collect();
        let mut children: Vec<Boxed> = node
            .children
            .iter()
            .map(|child| {
                if child.hidden {
                    self.node(child, (None, None), None)
                } else {
                    Boxed::default()
                }
            })
            .collect();
        let fill_main = |child: &Node| inner_main.is_some() && main_of(child) == Size::Fill;

        // Children that do not fill along the axis first; then the fills share what is left.
        for &i in &visible {
            let child = &node.children[i];
            if fill_main(child) {
                continue;
            }
            let cross = inner_cross.filter(|_| fills_cross(child));
            children[i] = self.node(child, given(None, cross), child_cap);
        }
        let gaps = node.gap * visible.len().saturating_sub(1) as f64;
        let fills: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|&i| fill_main(&node.children[i]))
            .collect();
        if let Some(inner_main) = inner_main {
            let used: f64 = visible
                .iter()
                .filter(|&&i| !fill_main(&node.children[i]))
                .map(|&i| main_size(&children[i]))
                .sum();
            let share = ((inner_main - used - gaps) / fills.len().max(1) as f64).max(0.);
            for &i in &fills {
                let child = &node.children[i];
                let cross = inner_cross.filter(|_| fills_cross(child));
                children[i] = self.node(child, given(Some(share), cross), child_cap);
            }
        }

        let content_main: f64 = visible
            .iter()
            .map(|&i| main_size(&children[i]))
            .sum::<f64>()
            + gaps;
        let content_cross = visible
            .iter()
            .map(|&i| cross_size(&children[i]))
            .fold(0., f64::max);
        let (w, h) = if row {
            (
                own_w.unwrap_or(content_main + pad_x),
                own_h.unwrap_or(content_cross + pad_y),
            )
        } else {
            (
                own_w.unwrap_or(content_cross + pad_x),
                own_h.unwrap_or(content_main + pad_y),
            )
        };
        let (final_main, final_cross) = if row {
            ((w - pad_x).max(0.), (h - pad_y).max(0.))
        } else {
            ((h - pad_y).max(0.), (w - pad_x).max(0.))
        };

        // A box that hugs across: children that fill across stretch to it.
        if inner_cross.is_none() {
            for &i in &visible {
                let child = &node.children[i];
                if fills_cross(child) && cross_size(&children[i]) < final_cross {
                    let main = fill_main(child).then(|| main_size(&children[i]));
                    children[i] = self.node(child, given(main, Some(final_cross)), child_cap);
                }
            }
        }

        let free = final_main - content_main;
        let (mut cursor, spacing) = match node.justify {
            Justify::Start => (0., node.gap),
            Justify::Center => (free / 2., node.gap),
            Justify::End => (free, node.gap),
            Justify::Between if visible.len() > 1 => {
                (0., node.gap + free.max(0.) / (visible.len() - 1) as f64)
            }
            Justify::Between => (0., node.gap),
        };
        for &i in &visible {
            let b = &mut children[i];
            let (bm, bc) = (main_size(b), cross_size(b));
            let across = match node.align {
                Align::Start => 0.,
                Align::Center => (final_cross - bc) / 2.,
                Align::End => final_cross - bc,
            };
            if row {
                b.x = left + cursor;
                b.y = top + across;
            } else {
                b.x = left + across;
                b.y = top + cursor;
            }
            cursor += bm + spacing;
        }
        Boxed {
            w,
            h,
            children,
            ..Boxed::default()
        }
    }
}

/// Break text into lines no wider than `width` (a word longer than that
/// keeps its own line); without a width, each paragraph is one line.
pub fn wrap(text: &str, face: Face, width: Option<f64>, measure: &mut dyn Measure) -> Vec<Line> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let Some(width) = width else {
            lines.push(Line {
                text: paragraph.to_owned(),
                width: measure.width(paragraph, face),
            });
            continue;
        };
        let mut current = String::new();
        let mut current_w = 0.;
        for word in paragraph.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_owned()
            } else {
                format!("{current} {word}")
            };
            let candidate_w = measure.width(&candidate, face);
            if current.is_empty() || candidate_w <= width + 0.5 {
                current = candidate;
                current_w = candidate_w;
            } else {
                lines.push(Line {
                    text: std::mem::take(&mut current),
                    width: current_w,
                });
                current_w = measure.width(word, face);
                current = word.to_owned();
            }
        }
        lines.push(Line {
            text: current,
            width: current_w,
        });
    }
    lines
}

/// An element with where it is on the screen and the elements around it,
/// for checks and lookups that walk the laid-out tree.
pub struct Visit<'a> {
    pub node: &'a Node,
    pub boxed: &'a Boxed,
    pub rect: Rect,
    /// From the root down to the parent, each with its rectangle.
    pub ancestors: &'a [(&'a Node, Rect)],
}

/// Every visible element, parents first.
pub fn visit<'a>(root: &'a Node, laid: &'a Boxed, f: &mut dyn FnMut(&Visit<'_>)) {
    fn go<'a>(
        node: &'a Node,
        boxed: &'a Boxed,
        origin: (f64, f64),
        ancestors: &mut Vec<(&'a Node, Rect)>,
        f: &mut dyn FnMut(&Visit<'_>),
    ) {
        if node.hidden {
            return;
        }
        let (x, y) = (origin.0 + boxed.x, origin.1 + boxed.y);
        let rect = Rect::new(x, y, x + boxed.w, y + boxed.h);
        f(&Visit {
            node,
            boxed,
            rect,
            ancestors,
        });
        ancestors.push((node, rect));
        for (child, placed) in node.children.iter().zip(&boxed.children) {
            go(child, placed, (x, y), ancestors, f);
        }
        ancestors.pop();
    }
    go(root, laid, (0., 0.), &mut Vec::new(), f);
}

/// Whether an element cuts its content off at its edge.
pub fn clips(node: &Node) -> bool {
    node.clip || node.kind == Kind::Image
}

/// The element a click at `point` (design points) lands on: the deepest
/// visible element under it, the later of two overlapping ones (it is drawn
/// on top), and never a part a clipping ancestor cuts off.
pub fn hit(root: &Node, laid: &Boxed, point: (f64, f64)) -> Option<String> {
    let inside =
        |r: &Rect| point.0 >= r.min_x && point.0 < r.max_x && point.1 >= r.min_y && point.1 < r.max_y;
    let mut found = None;
    visit(root, laid, &mut |v| {
        let shown = v
            .ancestors
            .iter()
            .all(|(node, rect)| !clips(node) || inside(rect));
        if shown && inside(&v.rect) {
            found = Some(v.node.id.clone());
        }
    });
    found
}

/// Where an element is on the screen.
pub fn rect_of(root: &Node, laid: &Boxed, id: &str) -> Option<Rect> {
    let mut found = None;
    visit(root, laid, &mut |v| {
        if found.is_none() && v.node.id == id {
            found = Some(v.rect);
        }
    });
    found
}

/// Where dragging an element by `delta` (design points) puts it.
#[derive(Debug, Clone, PartialEq)]
pub enum Moved {
    /// In a free box: its new offset in the parent.
    Offset { x: f64, y: f64 },
    /// In a column or a row: its new place among its siblings.
    Reorder { parent: String, index: usize },
}

/// What a drag of `id` by `delta` does: a free box's child is offset, a
/// column's or row's child is dropped where its centre has been carried
/// among its siblings. Nothing for the root, or a drag that changes nothing.
pub fn plan_move(root: &Node, laid: &Boxed, id: &str, delta: (f64, f64)) -> Option<Moved> {
    let mut plan = None;
    visit(root, laid, &mut |v| {
        if v.node.id != id {
            return;
        }
        let Some((parent, _)) = v.ancestors.last() else {
            return;
        };
        plan = match parent.layout {
            Layout::Free => {
                let (x, y) = (
                    (v.node.x + delta.0).round(),
                    (v.node.y + delta.1).round(),
                );
                ((x, y) != (v.node.x, v.node.y)).then_some(Moved::Offset { x, y })
            }
            flow => {
                let row = flow == Layout::Row;
                let centre = |r: &Rect| if row { (r.min_x + r.max_x) / 2. } else { (r.min_y + r.max_y) / 2. };
                let carried = centre(&v.rect) + if row { delta.0 } else { delta.1 };
                let siblings = &parent.children;
                let current = siblings.iter().position(|c| c.id == id);
                let mut before = 0;
                let mut rects = Vec::new();
                visit(root, laid, &mut |w| {
                    if w.node.id != id && siblings.iter().any(|c| c.id == w.node.id) {
                        rects.push(centre(&w.rect));
                    }
                });
                for c in rects {
                    if c < carried {
                        before += 1;
                    }
                }
                (current != Some(before)).then(|| Moved::Reorder {
                    parent: parent.id.clone(),
                    index: before,
                })
            }
        };
    });
    plan
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::tests::tokens;
    use super::*;
    use serde_json::json;

    /// Every character is half the font size wide.
    pub struct Mono;
    impl Measure for Mono {
        fn width(&mut self, text: &str, face: Face) -> f64 {
            text.chars().count() as f64 * face.size / 2.
        }
    }

    fn lay(value: serde_json::Value) -> (Node, Boxed) {
        let node = Node::read(&value).unwrap();
        let laid = layout(&node, &tokens(), &mut Mono);
        (node, laid)
    }

    fn at(b: &Boxed) -> (f64, f64, f64, f64) {
        (b.x, b.y, b.w, b.h)
    }

    #[test]
    fn a_click_lands_on_the_deepest_topmost_element_a_clip_still_shows() {
        let (node, laid) = lay(json!({
            "id": "screen", "type": "box", "width": 400, "height": 300, "layout": "free",
            "children": [
                { "id": "card", "type": "box", "x": 10, "y": 10, "width": 100, "height": 100, "clip": true,
                  "layout": "free", "children": [
                    { "id": "inner", "type": "box", "x": 50, "y": 50, "width": 100, "height": 20 }
                ] },
                { "id": "over", "type": "box", "x": 90, "y": 90, "width": 40, "height": 40 },
                { "id": "gone", "type": "box", "x": 300, "y": 10, "width": 40, "height": 40, "hidden": true }
            ]
        }));
        assert_eq!(hit(&node, &laid, (20., 20.)).as_deref(), Some("card"));
        assert_eq!(hit(&node, &laid, (70., 65.)).as_deref(), Some("inner"));
        // Drawn later, on top of the card and its child.
        assert_eq!(hit(&node, &laid, (100., 100.)).as_deref(), Some("over"));
        // The card's clip cuts its child off past its edge.
        assert_eq!(hit(&node, &laid, (140., 65.)).as_deref(), Some("screen"));
        assert_eq!(hit(&node, &laid, (310., 20.)).as_deref(), Some("screen"));
        assert_eq!(hit(&node, &laid, (500., 20.)), None);
    }

    #[test]
    fn a_column_stacks_its_children_inside_the_padding_and_they_fill_its_width() {
        let (_, laid) = lay(json!({
            "type": "box", "width": 400, "height": 300, "padding": [20, 10], "gap": 8,
            "children": [
                { "type": "text", "text": "Hello", "fontSize": 20, "lineHeight": 24 },
                { "type": "box", "height": 40 }
            ]
        }));
        assert_eq!((laid.w, laid.h), (400., 300.));
        assert_eq!(at(&laid.children[0]), (10., 20., 380., 24.));
        assert_eq!(at(&laid.children[1]), (10., 52., 380., 40.));
    }

    #[test]
    fn a_row_hugs_and_its_fill_children_share_what_is_left() {
        let (_, laid) = lay(json!({
            "type": "box", "width": 300, "height": "hug", "layout": "row", "gap": 10, "padding": 10,
            "children": [
                { "type": "box", "width": 40, "height": 20 },
                { "type": "box", "width": "fill", "height": 30 },
                { "type": "box", "width": "fill", "height": 10 }
            ]
        }));
        // 280 inside, 40 fixed and two gaps of 10 leave 220 for the two fills.
        assert_eq!(at(&laid.children[1]), (60., 10., 110., 30.));
        assert_eq!(at(&laid.children[2]), (180., 10., 110., 10.));
        assert_eq!(laid.h, 50., "the row hugs its tallest child");
    }

    #[test]
    fn justify_and_align_place_children_along_and_across() {
        let (_, laid) = lay(json!({
            "type": "box", "width": 200, "height": 100, "layout": "row", "justify": "between", "align": "center",
            "children": [ { "type": "box", "width": 20, "height": 20 }, { "type": "box", "width": 20, "height": 40 } ]
        }));
        assert_eq!(at(&laid.children[0]), (0., 40., 20., 20.));
        assert_eq!(at(&laid.children[1]), (180., 30., 20., 40.));
        let (_, centred) = lay(json!({
            "type": "box", "width": 200, "height": 100, "justify": "center", "align": "end",
            "children": [ { "type": "box", "width": 50, "height": 20 } ]
        }));
        assert_eq!(at(&centred.children[0]), (150., 40., 50., 20.));
    }

    #[test]
    fn text_wraps_at_its_width_and_hugs_when_it_has_none() {
        let (_, laid) = lay(json!({
            "type": "box", "width": 100, "height": 200, "align": "center",
            "children": [
                { "type": "text", "text": "one two three", "fontSize": 10, "lineHeight": 12, "width": 30 },
                { "type": "text", "text": "hi", "fontSize": 10 }
            ]
        }));
        let lines: Vec<_> = laid.children[0]
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(lines, ["one", "two", "three"]);
        assert_eq!(laid.children[0].h, 36.);
        // In a centred column, text with no width hugs and is centred.
        assert_eq!(at(&laid.children[1]).2, 10.);
        assert_eq!(laid.children[1].x, 45.);
    }

    #[test]
    fn text_with_no_width_wraps_at_the_space_there_is() {
        let (_, laid) = lay(json!({
            "type": "box", "width": 60, "height": 100, "align": "center",
            "children": [ { "type": "text", "text": "aaaa bbbb cccc", "fontSize": 10 } ]
        }));
        assert_eq!(laid.children[0].lines.len(), 2);
        assert!(laid.children[0].w <= 60.);
    }

    #[test]
    fn a_hugging_box_stretches_children_that_fill_across_it() {
        let (_, laid) = lay(json!({
            "type": "box", "width": 500, "height": 200, "layout": "row",
            "children": [{
                "type": "box", "padding": 8,
                "children": [
                    { "type": "box", "width": 120, "height": 10 },
                    { "type": "box", "width": "fill", "height": 10 }
                ]
            }]
        }));
        let card = &laid.children[0];
        assert_eq!(card.w, 136.);
        assert_eq!(card.children[1].w, 120.);
    }

    #[test]
    fn free_layout_places_children_by_position_and_hidden_ones_take_no_room() {
        let (_, laid) = lay(json!({
            "type": "box", "width": 300, "height": 200, "layout": "free",
            "children": [
                { "id": "a", "type": "box", "x": 30, "y": 40, "width": 50, "height": 50 },
                { "id": "b", "type": "box", "x": 60, "y": 60, "width": 50, "height": 50 }
            ]
        }));
        assert_eq!(at(&laid.children[1]), (60., 60., 50., 50.));
        let (_, column) = lay(json!({
            "type": "box", "width": 100, "height": 100, "gap": 10,
            "children": [ { "type": "box", "height": 10, "hidden": true }, { "type": "box", "height": 10 } ]
        }));
        assert_eq!(column.children[1].y, 0.);
    }

    #[test]
    fn an_elements_place_on_the_screen_adds_up_its_parents() {
        let (node, laid) = lay(json!({
            "id": "root", "type": "box", "width": 200, "height": 200, "padding": 20,
            "children": [{ "id": "card", "type": "box", "padding": 10, "children": [{ "id": "label", "type": "text", "text": "Hi" }] }]
        }));
        assert_eq!(
            rect_of(&node, &laid, "card"),
            Some(Rect::new(20., 20., 180., 62.))
        );
        assert_eq!(rect_of(&node, &laid, "ghost"), None);
        assert_eq!(
            rect_of(&node, &laid, "label"),
            Some(Rect::new(30., 30., 170., 52.))
        );
    }

    #[test]
    fn the_screen_is_the_roots_size_or_the_window() {
        let (_, laid) = lay(json!({ "type": "box" }));
        assert_eq!((laid.w, laid.h), SCREEN);
        let (_, page) = lay(
            json!({ "type": "box", "width": 390, "height": "hug", "children": [{ "type": "box", "height": 2000 }] }),
        );
        assert_eq!((page.w, page.h), (390., 2000.));
    }

    #[test]
    fn dragging_an_element_offsets_it_in_a_free_box_and_reorders_it_in_a_flow() {
        let (root, laid) = lay(json!({
            "id": "free", "type": "box", "layout": "free", "width": 200, "height": 200,
            "children": [ { "id": "a", "type": "box", "x": 10, "y": 20, "width": 30, "height": 30 } ]
        }));
        assert_eq!(
            plan_move(&root, &laid, "a", (5.4, -3.)),
            Some(Moved::Offset { x: 15., y: 17. })
        );
        assert_eq!(plan_move(&root, &laid, "a", (0.2, 0.)), None);
        assert_eq!(plan_move(&root, &laid, "free", (50., 0.)), None, "the screen stays put");

        let (root, laid) = lay(json!({
            "id": "col", "type": "box", "width": 100, "height": 200, "gap": 10,
            "children": [
                { "id": "a", "type": "box", "height": 20 },
                { "id": "b", "type": "box", "height": 20 },
                { "id": "c", "type": "box", "height": 20 }
            ]
        }));
        let reorder = |id: &str, dy: f64| plan_move(&root, &laid, id, (0., dy));
        assert_eq!(reorder("a", 70.), Some(Moved::Reorder { parent: "col".into(), index: 2 }));
        assert_eq!(reorder("c", -70.), Some(Moved::Reorder { parent: "col".into(), index: 0 }));
        assert_eq!(reorder("b", 10.), None, "carried a little, it keeps its place");

        let (root, laid) = lay(json!({
            "id": "row", "type": "box", "layout": "row", "width": 200, "height": 40,
            "children": [
                { "id": "a", "type": "box", "width": 40 },
                { "id": "b", "type": "box", "width": 40 }
            ]
        }));
        assert_eq!(
            plan_move(&root, &laid, "a", (60., 0.)),
            Some(Moved::Reorder { parent: "row".into(), index: 1 })
        );
    }
}
