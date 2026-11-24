//! A design frame's screen drawn natively. Its laid-out tree becomes a list
//! of marks (fills, shadows, strokes, lines of text, icons and pictures) in
//! design points, made once per layout ([`Laid`]); one element paints them
//! at the zoom's scale, so the canvas zooms every screen sharply in the same
//! frame as everything else without building, laying out or hit-testing
//! thousands of elements. A click is resolved against the layout
//! ([`layout::hit`]). Text too small to read is drawn as a bar of its ink
//! instead of being shaped, and nothing outside the window is drawn.
//! Wireframe draws the same elements in greys.

use crate::design::layout::{self, clips, rect_of, Boxed, Measure};
use crate::design::{glyph, Align, Colour, Face, Kind, Node, Tokens};
use autopilot_ui::images::Picture;
use gpui::{
    canvas, div, point, prelude::*, px, rgba, size, App, BorderStyle, Bounds, BoxShadow,
    ContentMask, Corners, Div, Edges, Font, FontWeight, Hsla, Image, MouseButton, ObjectFit,
    Pixels, Rgba, SharedString, TextRun, Window,
};
use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Text smaller than this on screen, in points, is drawn as a bar.
pub const GREEK_BELOW: f32 = 4.;
/// A fill smaller than this on screen, in points, both ways, is not drawn.
const SPECK: f32 = 0.35;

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

fn run(font: &Font, len: usize, weight: f32, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: Font {
            weight: FontWeight(weight),
            ..font.clone()
        },
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

impl Measure for TextMeasure<'_> {
    fn width(&mut self, text: &str, face: Face) -> f64 {
        if text.is_empty() {
            return 0.;
        }
        let line = self.window.text_system().shape_line(
            SharedString::from(text.to_owned()),
            px(face.size as f32),
            &[run(&self.font, text.len(), face.weight as f32, gpui::black())],
            None,
        );
        f32::from(line.width) as f64
    }
}

/// A design's layout and its marks, made the first time each look
/// (design, wireframe) is drawn: what the canvas keeps per design so a
/// frame at a new zoom only paints.
pub struct Laid {
    boxed: Boxed,
    /// The marks for the design look and for the wireframe.
    marks: [OnceCell<Rc<[Mark]>>; 2],
}

impl Laid {
    pub fn new(boxed: Boxed) -> Self {
        Laid {
            boxed,
            marks: Default::default(),
        }
    }
}

impl std::ops::Deref for Laid {
    type Target = Boxed;

    fn deref(&self) -> &Boxed {
        &self.boxed
    }
}

/// Where a click on an element goes: the element's id.
pub type OnPick = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub struct Art<'a> {
    pub root: &'a Arc<Node>,
    pub laid: &'a Rc<Laid>,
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
const PLACEHOLDER_INK: u32 = 0x7a8494ff;

/// A rectangle in design points from the screen's top-left corner.
#[derive(Debug, Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Area {
    /// On screen, at `scale` with the screen's corner at `origin`.
    fn at(&self, origin: gpui::Point<Pixels>, scale: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(origin.x + px(self.x * scale), origin.y + px(self.y * scale)),
            size(px(self.w * scale), px(self.h * scale)),
        )
    }
}

/// One thing the artboard paints, in order, in design points.
enum Mark {
    Shadow {
        area: Area,
        radius: f32,
        /// Offset down, blur, and opacity.
        kind: (f32, f32, f32),
    },
    Fill {
        area: Area,
        radius: f32,
        colour: Rgba,
    },
    /// A stroke inside the edge: its width and which sides (top, right,
    /// bottom, left) it draws.
    Edge {
        area: Area,
        radius: f32,
        width: f32,
        sides: [bool; 4],
        colour: Rgba,
    },
    /// One line of text in a box `line_height` tall.
    Text {
        x: f32,
        y: f32,
        width: f32,
        size: f32,
        line_height: f32,
        weight: f32,
        ink: Rgba,
        text: SharedString,
    },
    /// A glyph centred in its area.
    Glyph {
        area: Area,
        size: f32,
        ink: Rgba,
        text: SharedString,
    },
    /// An image element's picture; `src` is looked up when it is drawn.
    Picture {
        area: Area,
        radius: f32,
        src: SharedString,
        cover: bool,
        alpha: f32,
    },
    Clip(Area),
    Unclip,
}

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

    /// The marks for `node` placed at `boxed`, inside a parent whose
    /// top-left corner is at `origin`, at `alpha`.
    fn marks(&self, node: &Node, boxed: &Boxed, origin: (f32, f32), alpha: f32, out: &mut Vec<Mark>) {
        if node.hidden {
            return;
        }
        let area = Area {
            x: origin.0 + boxed.x as f32,
            y: origin.1 + boxed.y as f32,
            w: boxed.w as f32,
            h: boxed.h as f32,
        };
        let alpha = alpha * (node.opacity as f32).clamp(0., 1.);
        let fade = |mut colour: Rgba| {
            colour.a *= alpha;
            colour
        };
        let radius = node.radius.min(boxed.w.min(boxed.h) / 2.) as f32;
        let clip = clips(node);
        match node.kind {
            Kind::Box | Kind::Image => {
                if let Some((y, blur, opacity)) = shadow(&node.shadow) {
                    out.push(Mark::Shadow {
                        area,
                        radius,
                        kind: (y, blur, opacity * alpha),
                    });
                }
                if let Some(fill) = self.colour(node.fill.as_deref()) {
                    out.push(Mark::Fill {
                        area,
                        radius,
                        colour: fade(fill),
                    });
                }
            }
            Kind::Text => {
                let face = boxed.face.unwrap_or_else(|| self.tokens.face(node));
                let ink = fade(self.paint(self.tokens.text_colour(node)));
                for (i, line) in boxed.lines.iter().enumerate() {
                    let offset = match node.text_align {
                        Align::Start => 0.,
                        Align::Center => (boxed.w - line.width) / 2.,
                        Align::End => boxed.w - line.width,
                    };
                    out.push(Mark::Text {
                        x: area.x + offset as f32,
                        y: area.y + (i as f64 * face.line_height) as f32,
                        width: line.width as f32,
                        size: face.size as f32,
                        line_height: face.line_height as f32,
                        weight: face.weight as f32,
                        ink,
                        text: SharedString::from(line.text.clone()),
                    });
                }
            }
            Kind::Icon => out.push(Mark::Glyph {
                area,
                size: (boxed.w.min(boxed.h) * 0.9) as f32,
                ink: fade(self.paint(self.tokens.text_colour(node))),
                text: SharedString::new_static(glyph(&node.icon)),
            }),
        }
        if clip {
            out.push(Mark::Clip(area));
        }
        if node.kind == Kind::Image {
            out.push(Mark::Picture {
                area,
                radius,
                src: SharedString::from(node.src.clone()),
                cover: node.cover,
                alpha,
            });
        }
        for (child, placed) in node.children.iter().zip(&boxed.children) {
            self.marks(child, placed, (area.x, area.y), alpha, out);
        }
        if clip {
            out.push(Mark::Unclip);
        }
        // Drawn over the content and inside the edge, so it never moves it.
        if let Some(stroke) = self.colour(node.stroke.as_deref()) {
            if node.stroke_width > 0. {
                out.push(Mark::Edge {
                    area,
                    radius,
                    width: node.stroke_width as f32,
                    sides: node.stroke_sides,
                    colour: fade(stroke),
                });
            }
        }
    }

    /// This look's marks, made the first time they are asked for.
    fn all_marks(&self) -> Rc<[Mark]> {
        self.laid.marks[usize::from(self.wire)]
            .get_or_init(|| {
                let mut marks = Vec::new();
                self.marks(self.root, &self.laid.boxed, (0., 0.), 1., &mut marks);
                marks.into()
            })
            .clone()
    }
}

/// A shadow's offset down, blur and opacity, in design points.
fn shadow(kind: &str) -> Option<(f32, f32, f32)> {
    match kind {
        "sm" => Some((1., 3., 0x14 as f32 / 255.)),
        "md" => Some((4., 12., 0x1f as f32 / 255.)),
        "lg" => Some((12., 32., 0x29 as f32 / 255.)),
        _ => None,
    }
}

/// The pictures an artboard shows, by source, as they stand now.
type Pictures = HashMap<SharedString, Arc<Image>>;

/// Paint `marks` at `scale` with the screen's top-left corner at `origin`.
fn paint(
    marks: &[Mark],
    origin: gpui::Point<Pixels>,
    scale: f32,
    pictures: &Pictures,
    window: &mut Window,
    cx: &mut App,
) {
    let s = scale;
    let font = window.text_style().font();
    let mut masks: Vec<ContentMask<Pixels>> = vec![window.content_mask()];
    for mark in marks {
        // What is outside the window or a clip is skipped, so a screen
        // zoomed past the window's edge shapes only the text that is seen.
        let shown = masks.last().map(|mask| mask.bounds).unwrap_or_default();
        let clipped = masks.len() > 1;
        let under = |window: &mut Window, f: &mut dyn FnMut(&mut Window)| {
            if clipped {
                window.with_content_mask(masks.last().cloned(), |window| f(window));
            } else {
                f(window);
            }
        };
        match mark {
            Mark::Shadow { area, radius, kind } => {
                let bounds = area.at(origin, s);
                let (y, blur, opacity) = *kind;
                let shadow = BoxShadow {
                    color: gpui::black().opacity(opacity),
                    offset: point(px(0.), px(y * s)),
                    blur_radius: px(blur * s),
                    spread_radius: px(0.),
                };
                under(window, &mut |window| {
                    window.paint_shadows(bounds, Corners::all(px(radius * s)), std::slice::from_ref(&shadow))
                });
            }
            Mark::Fill {
                area,
                radius,
                colour,
            } => {
                let bounds = area.at(origin, s);
                if (area.w * s < SPECK && area.h * s < SPECK) || !bounds.intersects(&shown) {
                    continue;
                }
                under(window, &mut |window| {
                    window.paint_quad(gpui::fill(bounds, *colour).corner_radii(px(radius * s)))
                });
            }
            Mark::Edge {
                area,
                radius,
                width,
                sides,
                colour,
            } => {
                let bounds = area.at(origin, s);
                if !bounds.intersects(&shown) {
                    continue;
                }
                let width = px((width * s).max(0.5));
                let side = |on: bool| if on { width } else { px(0.) };
                let edges = Edges {
                    top: side(sides[0]),
                    right: side(sides[1]),
                    bottom: side(sides[2]),
                    left: side(sides[3]),
                };
                under(window, &mut |window| {
                    window.paint_quad(gpui::quad(
                        bounds,
                        Corners::all(px(radius * s)),
                        gpui::transparent_black(),
                        edges,
                        *colour,
                        BorderStyle::Solid,
                    ))
                });
            }
            Mark::Text {
                x,
                y,
                width,
                size,
                line_height,
                weight,
                ink,
                text,
            } => {
                let line = Area {
                    x: *x,
                    y: *y,
                    w: width.max(1.),
                    h: *line_height,
                };
                let bounds = line.at(origin, s);
                if !bounds.intersects(&shown) {
                    continue;
                }
                if size * s < GREEK_BELOW {
                    // Too small to read: the line's ink, as a bar where it sits.
                    let bar = (size * s * 0.55).max(0.5);
                    let mut faint = *ink;
                    faint.a *= 0.45;
                    let bar = Bounds::new(
                        point(bounds.origin.x, bounds.origin.y + (bounds.size.height - px(bar)) / 2.),
                        gpui::size(px(width * s), px(bar)),
                    );
                    under(window, &mut |window| window.paint_quad(gpui::fill(bar, faint)));
                    continue;
                }
                let shaped = window.text_system().shape_line(
                    text.clone(),
                    px(size * s),
                    &[run(&font, text.len(), *weight, Hsla::from(*ink))],
                    None,
                );
                under(window, &mut |window| {
                    let _ = shaped.paint(bounds.origin, px(line_height * s), window, cx);
                });
            }
            Mark::Glyph {
                area,
                size,
                ink,
                text,
            } => {
                let bounds = area.at(origin, s);
                if size * s < GREEK_BELOW || !bounds.intersects(&shown) {
                    continue;
                }
                let shaped = window.text_system().shape_line(
                    text.clone(),
                    px(size * s),
                    &[run(&font, text.len(), 400., Hsla::from(*ink))],
                    None,
                );
                let at = point(
                    bounds.origin.x + (bounds.size.width - shaped.width) / 2.,
                    bounds.origin.y,
                );
                under(window, &mut |window| {
                    let _ = shaped.paint(at, bounds.size.height, window, cx);
                });
            }
            Mark::Picture {
                area,
                radius,
                src,
                cover,
                alpha,
            } => {
                let bounds = area.at(origin, s);
                if !bounds.intersects(&shown) {
                    continue;
                }
                let data = pictures
                    .get(src)
                    .and_then(|image| image.clone().use_render_image(window, cx));
                let Some(data) = data else {
                    // Loading, failed, or a wireframe: the placeholder.
                    let fill = Rgba {
                        a: *alpha,
                        ..rgba(PLACEHOLDER)
                    };
                    let ink = Rgba {
                        a: *alpha,
                        ..rgba(PLACEHOLDER_INK)
                    };
                    under(window, &mut |window| window.paint_quad(gpui::fill(bounds, fill)));
                    if 14. * s >= GREEK_BELOW {
                        let shaped = window.text_system().shape_line(
                            SharedString::new_static("▧"),
                            px(14. * s),
                            &[run(&font, "▧".len(), 400., Hsla::from(ink))],
                            None,
                        );
                        let at = point(
                            bounds.origin.x + (bounds.size.width - shaped.width) / 2.,
                            bounds.origin.y,
                        );
                        under(window, &mut |window| {
                            let _ = shaped.paint(at, bounds.size.height, window, cx);
                        });
                    }
                    continue;
                };
                let fit = if *cover {
                    ObjectFit::Cover
                } else {
                    ObjectFit::Contain
                };
                let placed = fit.get_bounds(bounds, data.size(0));
                let corners = if *cover {
                    Corners::default()
                } else {
                    Corners::all(px(radius * s))
                };
                under(window, &mut |window| {
                    let _ = window.paint_image(placed, corners, data.clone(), 0, false);
                });
            }
            Mark::Clip(area) => {
                let bounds = area.at(origin, s);
                let parent = masks.last().cloned().unwrap_or_default();
                masks.push(ContentMask { bounds }.intersect(&parent));
            }
            Mark::Unclip => {
                if masks.len() > 1 {
                    masks.pop();
                }
            }
        }
    }
}

/// The screen at its laid-out size times the scale, the selection outlined on top.
pub fn render(art: Art) -> Div {
    let s = art.scale;
    let marks = art.all_marks();
    // Only the pictures this screen shows, and only when it is not a wireframe.
    let pictures: Pictures = if art.wire {
        Pictures::new()
    } else {
        marks
            .iter()
            .filter_map(|mark| match mark {
                Mark::Picture { src, .. } => match art.images.get(src.as_ref()) {
                    Some(Picture::Ready { image, .. }) => Some((src.clone(), image.clone())),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    let origin: Rc<Cell<gpui::Point<Pixels>>> = Rc::default();
    let painted_at = origin.clone();
    let painted = canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            painted_at.set(bounds.origin);
            paint(&marks, bounds.origin, s, &pictures, window, cx);
        },
    )
    .absolute()
    .inset_0();
    let mut board = div()
        .relative()
        .flex_none()
        .w(px(art.laid.w as f32 * s))
        .h(px(art.laid.h as f32 * s))
        .overflow_hidden()
        .child(painted);
    if let Some(pick) = art.on_pick.clone() {
        // One listener for the screen: the click is found in the layout.
        let root = art.root.clone();
        let laid = art.laid.clone();
        board = board.on_mouse_down(MouseButton::Left, move |event, window, cx| {
            let at = origin.get();
            let scale = s.max(f32::EPSILON) as f64;
            let local = (
                f32::from(event.position.x - at.x) as f64 / scale,
                f32::from(event.position.y - at.y) as f64 / scale,
            );
            if let Some(id) = layout::hit(&root, &laid, local) {
                cx.stop_propagation();
                pick(id, window, cx);
            }
        });
    }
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
