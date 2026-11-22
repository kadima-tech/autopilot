//! A design frame's screen drawn natively: every element of its laid-out tree
//! is a GPUI element at its place times the scale, so the canvas zooms it
//! sharply in the same frame as everything else and a click lands on the
//! element under the pointer. Wireframe draws the same elements in greys.

use crate::design::layout::{rect_of, Boxed, Measure};
use crate::design::{glyph, Align, Colour, Face, Kind, Node, Tokens};
use autopilot_ui::images::Picture;
use gpui::{
    div, img, point, prelude::*, px, rgba, AnyElement, App, BoxShadow, Div, Font, FontWeight,
    MouseButton, ObjectFit, Rgba, SharedString, TextRun, Window,
};
use std::collections::HashMap;
use std::rc::Rc;

/// Measures text with the window's text system, in the font the artboard draws with.
pub struct TextMeasure<'a> {
    window: &'a Window,
    font: Font,
}

impl<'a> TextMeasure<'a> {
    pub fn new(window: &'a Window) -> Self {
        TextMeasure {
            window,
            font: window.text_style().font(),
        }
    }
}

impl Measure for TextMeasure<'_> {
    fn width(&mut self, text: &str, face: Face) -> f64 {
        if text.is_empty() {
            return 0.;
        }
        let run = TextRun {
            len: text.len(),
            font: Font {
                weight: FontWeight(face.weight as f32),
                ..self.font.clone()
            },
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self.window.text_system().shape_line(
            SharedString::from(text.to_owned()),
            px(face.size as f32),
            &[run],
            None,
        );
        f32::from(line.width) as f64
    }
}

/// Where a click on an element goes: the element's id.
pub type OnPick = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub struct Art<'a> {
    pub root: &'a Node,
    pub laid: &'a Boxed,
    pub tokens: &'a Tokens,
    /// Screen points per design point.
    pub scale: f32,
    pub wire: bool,
    pub images: &'a HashMap<String, Picture>,
    /// The element outlined as selected.
    pub selected: Option<&'a str>,
    pub on_pick: Option<OnPick>,
}

/// The selection's outline and its size label.
const SELECTION: u32 = 0x3d7bffff;
const PLACEHOLDER: u32 = 0xdfe3eaff;

impl Art<'_> {
    /// The screen's own fill, for the space around it when the sheet's shape
    /// is not the screen's, so a dark app is not framed in white bands.
    pub fn backdrop(&self) -> Option<Rgba> {
        self.colour(self.root.fill.as_deref())
    }

    fn paint(&self, colour: Colour) -> Rgba {
        rgba(if self.wire { colour.grey() } else { colour }.rgba())
    }

    fn colour(&self, value: Option<&str>) -> Option<Rgba> {
        self.tokens.colour(value).map(|c| self.paint(c))
    }

    fn element(&self, node: &Node, boxed: &Boxed) -> AnyElement {
        let s = self.scale;
        let at = |v: f64| px(v as f32 * s);
        let mut el = div()
            .absolute()
            .left(at(boxed.x))
            .top(at(boxed.y))
            .w(at(boxed.w))
            .h(at(boxed.h));
        if node.hidden {
            return el.into_any_element();
        }
        if node.opacity < 1. {
            el = el.opacity(node.opacity as f32);
        }
        let radius = at(node.radius.min(boxed.w.min(boxed.h) / 2.));
        match node.kind {
            Kind::Box | Kind::Image => {
                if let Some(fill) = self.colour(node.fill.as_deref()) {
                    el = el.bg(fill);
                }
                el = el.rounded(radius);
                if let Some(shadow) = shadow(&node.shadow, s) {
                    el = el.shadow(vec![shadow]);
                }
                if node.clip || node.kind == Kind::Image {
                    el = el.overflow_hidden();
                }
            }
            Kind::Text => {
                let face = boxed.face.unwrap_or_else(|| self.tokens.face(node));
                let ink = self.paint(self.tokens.text_colour(node));
                el = el
                    .text_size(at(face.size))
                    .line_height(at(face.line_height))
                    .font_weight(FontWeight(face.weight as f32))
                    .text_color(ink)
                    .whitespace_nowrap();
                for (i, line) in boxed.lines.iter().enumerate() {
                    let offset = match node.text_align {
                        Align::Start => 0.,
                        Align::Center => (boxed.w - line.width) / 2.,
                        Align::End => boxed.w - line.width,
                    };
                    el = el.child(
                        div()
                            .absolute()
                            .left(at(offset))
                            .top(at(i as f64 * face.line_height))
                            .child(line.text.clone()),
                    );
                }
            }
            Kind::Icon => {
                let ink = self.paint(self.tokens.text_colour(node));
                el = el
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(at(boxed.w.min(boxed.h) * 0.9))
                    .line_height(at(boxed.h))
                    .text_color(ink)
                    .child(glyph(&node.icon));
            }
        }
        if node.kind == Kind::Image {
            el = el.child(self.picture(node));
        }
        for (child, placed) in node.children.iter().zip(&boxed.children) {
            el = el.child(self.element(child, placed));
        }
        // Drawn over the content and inside the edge, so it never moves it.
        if let Some(stroke) = self.colour(node.stroke.as_deref()) {
            if node.stroke_width > 0. {
                let width = px((node.stroke_width as f32 * s).max(0.5));
                let [top, right, bottom, left] = node.stroke_sides;
                let mut edge = div().absolute().inset_0().rounded(radius).border_color(stroke);
                if top {
                    edge = edge.border_t(width);
                }
                if right {
                    edge = edge.border_r(width);
                }
                if bottom {
                    edge = edge.border_b(width);
                }
                if left {
                    edge = edge.border_l(width);
                }
                el = el.child(edge);
            }
        }
        if let Some(pick) = self.on_pick.clone() {
            let id = node.id.clone();
            el = el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                pick(id.clone(), window, cx);
            });
        }
        el.into_any_element()
    }

    fn picture(&self, node: &Node) -> AnyElement {
        match self.images.get(&node.src) {
            Some(Picture::Ready { image, .. }) if !self.wire => img(image.clone())
                .size_full()
                .object_fit(if node.cover {
                    ObjectFit::Cover
                } else {
                    ObjectFit::Contain
                })
                .into_any_element(),
            _ => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(PLACEHOLDER))
                .text_color(rgba(0x7a8494ff))
                .text_size(px(14. * self.scale))
                .child("▧")
                .into_any_element(),
        }
    }
}

fn shadow(kind: &str, scale: f32) -> Option<BoxShadow> {
    let (y, blur, alpha) = match kind {
        "sm" => (1., 3., 0x14),
        "md" => (4., 12., 0x1f),
        "lg" => (12., 32., 0x29),
        _ => return None,
    };
    Some(BoxShadow {
        color: rgba(alpha).into(),
        offset: point(px(0.), px(y * scale)),
        blur_radius: px(blur * scale),
        spread_radius: px(0.),
    })
}

/// The screen at its laid-out size times the scale, the selection outlined on top.
pub fn render(art: Art) -> Div {
    let s = art.scale;
    let mut board = div()
        .relative()
        .flex_none()
        .w(px(art.laid.w as f32 * s))
        .h(px(art.laid.h as f32 * s))
        .overflow_hidden()
        .child(art.element(art.root, art.laid));
    if let Some(rect) = art.selected.and_then(|id| rect_of(art.root, art.laid, id)) {
        let label = format!("{} × {}", rect.width().round(), rect.height().round());
        let below = rect.max_y * s as f64 + 18. < art.laid.h * s as f64;
        board = board.child(
            div()
                .absolute()
                .left(px(rect.min_x as f32 * s - 1.))
                .top(px(rect.min_y as f32 * s - 1.))
                .w(px(rect.width() as f32 * s + 2.))
                .h(px(rect.height() as f32 * s + 2.))
                .border(px(1.5))
                .border_color(rgba(SELECTION))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .when(below, |el| el.top_full().mt(px(3.)))
                        .when(!below, |el| el.bottom(px(2.)).left(px(2.)))
                        .px(px(4.))
                        .rounded(px(3.))
                        .bg(rgba(SELECTION))
                        .text_color(rgba(0xffffffff))
                        .text_size(px(10.))
                        .line_height(px(14.))
                        .whitespace_nowrap()
                        .child(label),
                ),
        );
    }
    board
}
