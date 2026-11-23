//! A design frame's screen as elements: the lenient read side of the element
//! tree in `plugins/canvas/design.ts`, the design tokens the server sends,
//! the operations that change one element, and the properties the inspector
//! edits. Laying a tree out is `layout`, checking it against the design rules
//! is `rules`. No GPUI here, so all of it is tested.

pub mod layout;
pub mod rules;

use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/* The element tree ------------------------------------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Box,
    Text,
    Image,
    Icon,
}

/// A size on one axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Size {
    /// Not given: a column's children fill its width, everything else hugs.
    #[default]
    Auto,
    Hug,
    Fill,
    Fixed(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Column,
    Row,
    Free,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    Between,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Node {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub role: String,
    pub hidden: bool,
    pub opacity: f64,
    pub width: Size,
    pub height: Size,
    pub x: f64,
    pub y: f64,
    pub layout: Layout,
    pub gap: f64,
    /// Top, right, bottom, left.
    pub padding: [f64; 4],
    pub align: Align,
    pub justify: Justify,
    pub fill: Option<String>,
    pub stroke: Option<String>,
    pub stroke_width: f64,
    /// Which edges the stroke draws: top, right, bottom, left.
    pub stroke_sides: [bool; 4],
    pub radius: f64,
    /// `sm`, `md`, `lg`, or empty for none.
    pub shadow: String,
    pub clip: bool,
    pub text: String,
    pub text_style: Option<String>,
    pub font_size: Option<f64>,
    pub font_weight: Option<u16>,
    pub line_height: Option<f64>,
    pub color: Option<String>,
    pub text_align: Align,
    pub src: String,
    pub alt: String,
    pub cover: bool,
    pub icon: String,
    pub children: Vec<Node>,
    /// The element as stored, so the inspector shows what was written.
    pub raw: Map<String, Value>,
}

fn size(value: Option<&Value>) -> Size {
    match value {
        Some(Value::Number(n)) => n.as_f64().map_or(Size::Auto, |n| Size::Fixed(n.max(0.))),
        Some(Value::String(s)) if s == "hug" => Size::Hug,
        Some(Value::String(s)) if s == "fill" => Size::Fill,
        _ => Size::Auto,
    }
}

fn align(value: Option<&str>) -> Align {
    match value {
        Some("center") => Align::Center,
        Some("end") => Align::End,
        _ => Align::Start,
    }
}

/// CSS shorthand: all sides, [vertical, horizontal], [top, horizontal, bottom] or all four.
pub fn padding(value: Option<&Value>) -> [f64; 4] {
    let n = |v: &Value| v.as_f64().unwrap_or(0.).max(0.);
    match value {
        Some(Value::Number(_)) => [n(value.unwrap()); 4],
        Some(Value::Array(sides)) => match sides.as_slice() {
            [all] => [n(all); 4],
            [v, h] => [n(v), n(h), n(v), n(h)],
            [t, h, b] => [n(t), n(h), n(b), n(h)],
            [t, r, b, l, ..] => [n(t), n(r), n(b), n(l)],
            [] => [0.; 4],
        },
        _ => [0.; 4],
    }
}

impl Node {
    /// Read an element leniently: what is malformed falls back to its default,
    /// a child that is not an element is dropped.
    pub fn read(value: &Value) -> Option<Node> {
        let raw = value.as_object()?;
        let s = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let opt = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let f = |key: &str| raw.get(key).and_then(Value::as_f64);
        let kind = match raw.get("type").and_then(Value::as_str) {
            Some("text") => Kind::Text,
            Some("image") => Kind::Image,
            Some("icon") => Kind::Icon,
            _ => Kind::Box,
        };
        Some(Node {
            id: s("id"),
            kind,
            name: s("name"),
            role: s("role"),
            hidden: raw.get("hidden").and_then(Value::as_bool).unwrap_or(false),
            opacity: f("opacity").unwrap_or(1.).clamp(0., 1.),
            width: size(raw.get("width")),
            height: size(raw.get("height")),
            x: f("x").unwrap_or(0.),
            y: f("y").unwrap_or(0.),
            layout: match raw.get("layout").and_then(Value::as_str) {
                Some("row") => Layout::Row,
                Some("free") => Layout::Free,
                _ => Layout::Column,
            },
            gap: f("gap").unwrap_or(0.).max(0.),
            padding: padding(raw.get("padding")),
            align: align(raw.get("align").and_then(Value::as_str)),
            justify: match raw.get("justify").and_then(Value::as_str) {
                Some("center") => Justify::Center,
                Some("end") => Justify::End,
                Some("between") => Justify::Between,
                _ => Justify::Start,
            },
            fill: opt("fill"),
            stroke: opt("stroke"),
            stroke_width: f("strokeWidth").unwrap_or(1.).max(0.),
            stroke_sides: stroke_sides(raw.get("strokeSides").and_then(Value::as_str)),
            radius: f("radius").unwrap_or(0.).max(0.),
            shadow: s("shadow").replace("none", ""),
            clip: raw.get("clip").and_then(Value::as_bool).unwrap_or(false),
            text: s("text"),
            text_style: opt("textStyle"),
            font_size: f("fontSize").filter(|v| *v > 0.),
            font_weight: f("fontWeight").map(|v| v.clamp(100., 900.) as u16),
            line_height: f("lineHeight").filter(|v| *v > 0.),
            color: opt("color"),
            text_align: align(raw.get("textAlign").and_then(Value::as_str)),
            src: s("src"),
            alt: s("alt"),
            cover: raw.get("fit").and_then(Value::as_str) != Some("contain"),
            icon: s("icon"),
            children: raw
                .get("children")
                .and_then(Value::as_array)
                .map(|children| children.iter().filter_map(Node::read).collect())
                .unwrap_or_default(),
            raw: raw.clone(),
        })
    }

    pub fn is_box(&self) -> bool {
        self.kind == Kind::Box
    }

    /// What the layers list and the selection call the element: its name, its
    /// role, its text, or its type.
    pub fn label(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let role = humanise(&self.role);
        let kind = match self.kind {
            Kind::Box => "Box",
            Kind::Text => "Text",
            Kind::Image => "Image",
            Kind::Icon => "Icon",
        };
        let base = if role.is_empty() {
            kind.to_owned()
        } else {
            role
        };
        let excerpt = match self.kind {
            Kind::Text => excerpt(&self.text),
            Kind::Icon => self.icon.clone(),
            _ => String::new(),
        };
        if excerpt.is_empty() {
            base
        } else {
            format!("{base} · {excerpt}")
        }
    }

    pub fn find(&self, id: &str) -> Option<&Node> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }

    /// The elements from the root down to `id`, both included.
    pub fn path(&self, id: &str) -> Option<Vec<&Node>> {
        if self.id == id {
            return Some(vec![self]);
        }
        self.children.iter().find_map(|child| {
            let mut path = child.path(id)?;
            path.insert(0, self);
            Some(path)
        })
    }

    /// Every element with its depth, parents first: the layers list.
    pub fn outline(&self) -> Vec<(usize, &Node)> {
        fn go<'a>(node: &'a Node, depth: usize, out: &mut Vec<(usize, &'a Node)>) {
            out.push((depth, node));
            for child in &node.children {
                go(child, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        go(self, 0, &mut out);
        out
    }

    /// Image sources the tree shows, to load once each.
    pub fn images(&self) -> Vec<String> {
        self.outline()
            .into_iter()
            .filter(|(_, node)| node.kind == Kind::Image && !node.src.is_empty())
            .map(|(_, node)| node.src.clone())
            .collect()
    }

    /// Whether a pointer acts on the element: a play-through follows it.
    pub fn is_interactive(&self) -> bool {
        INTERACTIVE.contains(&self.role.as_str())
    }
}

/// Roles a pointer acts on; they must be large enough to hit.
pub const INTERACTIVE: &[&str] = &[
    "button",
    "iconButton",
    "link",
    "input",
    "textarea",
    "select",
    "checkbox",
    "radio",
    "toggle",
    "slider",
    "tab",
    "menuItem",
    "chip",
];

fn humanise(role: &str) -> String {
    let mut out = String::new();
    for (i, c) in role.chars().enumerate() {
        if i == 0 {
            out.extend(c.to_uppercase());
        } else if c.is_uppercase() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn excerpt(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() > 24 {
        format!("{}…", line.chars().take(23).collect::<String>())
    } else {
        line.to_owned()
    }
}

/// A frame's design: its root element, and a fingerprint of what was stored
/// so a layout is computed once per change rather than once per frame. The
/// tree is shared, so what draws it can keep it without copying it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Design {
    pub root: std::sync::Arc<Node>,
    pub fingerprint: u64,
}

impl Design {
    pub fn read(value: &Value) -> Option<Design> {
        let root = Node::read(value)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.to_string().hash(&mut hasher);
        Some(Design {
            root: std::sync::Arc::new(root),
            fingerprint: hasher.finish(),
        })
    }
}

/// `Frame::design`: a design, or none when the field is missing or not an element.
pub fn read_design<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Design>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(Design::read(&value))
}

/* Design tokens ------------------------------------------------------------- */

#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TypeStyle {
    pub size: f64,
    pub line_height: f64,
    pub weight: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct Contrast {
    pub body: f64,
    pub large: f64,
}

impl Default for Contrast {
    fn default() -> Self {
        Contrast {
            body: 4.5,
            large: 3.,
        }
    }
}

/// The design system the server sends with the canvas (`DESIGN_TOKENS`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tokens {
    pub colors: HashMap<String, String>,
    #[serde(rename = "type")]
    pub type_scale: HashMap<String, TypeStyle>,
    pub grid: f64,
    pub radius: HashMap<String, f64>,
    pub min_target: f64,
    pub contrast: Contrast,
}

impl Default for Tokens {
    fn default() -> Self {
        Tokens {
            colors: HashMap::new(),
            type_scale: HashMap::new(),
            grid: 4.,
            radius: HashMap::new(),
            min_target: 24.,
            contrast: Contrast::default(),
        }
    }
}

/// A colour with straight alpha, each channel 0–1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colour {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Colour {
    pub const WHITE: Colour = Colour {
        r: 1.,
        g: 1.,
        b: 1.,
        a: 1.,
    };
    /// Text drawn with no colour of its own and no `text` token.
    pub const INK: Colour = Colour {
        r: 0.08,
        g: 0.1,
        b: 0.14,
        a: 1.,
    };

    /// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
    pub fn hex(value: &str) -> Option<Colour> {
        let digits = value.strip_prefix('#')?;
        let expand: String = match digits.len() {
            3 | 4 => digits.chars().flat_map(|c| [c, c]).collect(),
            6 | 8 => digits.to_owned(),
            _ => return None,
        };
        let channel = |i: usize| {
            u8::from_str_radix(expand.get(i * 2..i * 2 + 2)?, 16)
                .ok()
                .map(|v| v as f64 / 255.)
        };
        Some(Colour {
            r: channel(0)?,
            g: channel(1)?,
            b: channel(2)?,
            a: if expand.len() == 8 { channel(3)? } else { 1. },
        })
    }

    /// `0xRRGGBBAA`, as GPUI's `rgba` takes it.
    pub fn rgba(self) -> u32 {
        let c = |v: f64| (v.clamp(0., 1.) * 255.).round() as u32;
        (c(self.r) << 24) | (c(self.g) << 16) | (c(self.b) << 8) | c(self.a)
    }

    /// WCAG relative luminance.
    pub fn luminance(self) -> f64 {
        let lin = |v: f64| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// This colour laid over `under`.
    pub fn over(self, under: Colour) -> Colour {
        let mix = |a: f64, b: f64| a * self.a + b * (1. - self.a);
        Colour {
            r: mix(self.r, under.r),
            g: mix(self.g, under.g),
            b: mix(self.b, under.b),
            a: 1.,
        }
    }

    /// The grey a wireframe draws this colour as, keeping its lightness.
    pub fn grey(self) -> Colour {
        let l = 0.299 * self.r + 0.587 * self.g + 0.114 * self.b;
        Colour {
            r: l,
            g: l,
            b: l,
            a: self.a,
        }
    }
}

/// WCAG contrast ratio of two opaque colours, 1–21.
pub fn contrast(a: Colour, b: Colour) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// How a text element is set: from its style on the type scale, with its own overrides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub size: f64,
    pub line_height: f64,
    pub weight: u16,
}

impl Tokens {
    /// A token name or a hex colour; `None` for transparent or unknown.
    pub fn colour(&self, value: Option<&str>) -> Option<Colour> {
        let value = value?.trim();
        if value.starts_with('#') {
            return Colour::hex(value);
        }
        Colour::hex(self.colors.get(value)?)
    }

    pub fn text_colour(&self, node: &Node) -> Colour {
        self.colour(node.color.as_deref())
            .or_else(|| self.colour(Some("text")))
            .unwrap_or(Colour::INK)
    }

    pub fn face(&self, node: &Node) -> Face {
        let style = node
            .text_style
            .as_deref()
            .and_then(|name| self.type_scale.get(name))
            .or_else(|| self.type_scale.get("body"))
            .copied()
            .unwrap_or(TypeStyle {
                size: 15.,
                line_height: 22.,
                weight: 400.,
            });
        let size = node.font_size.unwrap_or(style.size).max(1.);
        // A size given without a line height keeps the style's leading.
        let leading = if style.size > 0. {
            style.line_height / style.size
        } else {
            1.4
        };
        Face {
            size,
            line_height: node.line_height.unwrap_or(size * leading).max(1.),
            weight: node.font_weight.unwrap_or(style.weight as u16),
        }
    }

    /// The type scale's sizes, smallest first.
    pub fn scale_sizes(&self) -> Vec<f64> {
        let mut sizes: Vec<f64> = self.type_scale.values().map(|s| s.size).collect();
        sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        sizes.dedup();
        sizes
    }

    pub fn colour_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.colors.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn style_names(&self) -> Vec<String> {
        let mut names: Vec<(f64, String)> = self
            .type_scale
            .iter()
            .map(|(name, style)| (-style.size, name.clone()))
            .collect();
        names.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        names.into_iter().map(|(_, name)| name).collect()
    }
}

/// A glyph for an icon name, until the canvas has an icon set.
pub fn glyph(name: &str) -> &'static str {
    match name {
        "search" => "⌕",
        "plus" | "add" => "+",
        "close" | "x" => "×",
        "check" => "✓",
        "menu" => "☰",
        "user" | "person" | "account" => "◉",
        "settings" | "gear" => "⚙",
        "arrow-right" | "chevron-right" | "next" => "›",
        "arrow-left" | "chevron-left" | "back" => "‹",
        "arrow-up" | "send" => "↑",
        "arrow-down" => "↓",
        "caret-down" => "▾",
        "caret-right" => "▸",
        "dot" | "circle" | "status" => "●",
        "image" | "picture" => "▧",
        "bug" => "✱",
        "mic" | "voice" => "◖",
        "copy" => "⧉",
        "refresh" | "redo" => "↻",
        "external" | "open" => "↗",
        "branch" | "git" => "⑂",
        "chevron-down" | "expand" => "⌄",
        "chevron-up" => "⌃",
        "home" => "⌂",
        "star" => "★",
        "heart" => "♥",
        "bell" | "notification" => "◔",
        "mail" | "email" => "✉",
        "calendar" => "▦",
        "edit" | "pencil" => "✎",
        "trash" | "delete" => "⌫",
        "info" => "ℹ",
        "warning" | "alert" => "⚠",
        "lock" => "⚿",
        "more" | "dots" => "…",
        "filter" => "⚲",
        "upload" => "⇪",
        "download" => "⇩",
        "play" => "▶",
        "link" => "⛓",
        _ => "◇",
    }
}

/* Operations on one element ------------------------------------------------- */

pub fn update(frame: &str, node: &str, key: &str, value: Value) -> Value {
    json!({ "op": "node.update", "frame": frame, "node": node, "set": { key: value } })
}

/// Several properties of one element in one operation.
pub fn update_many(frame: &str, node: &str, set: Value) -> Value {
    json!({ "op": "node.update", "frame": frame, "node": node, "set": set })
}

pub fn add(frame: &str, parent: &str, node: Value, index: Option<usize>) -> Value {
    let mut op = json!({ "op": "node.add", "frame": frame, "parent": parent, "node": node });
    if let Some(index) = index {
        op["index"] = json!(index);
    }
    op
}

pub fn remove(frame: &str, node: &str) -> Value {
    json!({ "op": "node.remove", "frame": frame, "node": node })
}

pub fn move_to(frame: &str, node: &str, parent: &str, index: usize) -> Value {
    json!({ "op": "node.move", "frame": frame, "node": node, "parent": parent, "index": index })
}

/// The elements the inspector inserts, each built from the primitives with its role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Insert {
    Text,
    Stack,
    Button,
    Input,
    Card,
    Image,
    Icon,
}

impl Insert {
    pub const ALL: [Insert; 7] = [
        Self::Text,
        Self::Stack,
        Self::Button,
        Self::Input,
        Self::Card,
        Self::Image,
        Self::Icon,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Stack => "Stack",
            Self::Button => "Button",
            Self::Input => "Input",
            Self::Card => "Card",
            Self::Image => "Image",
            Self::Icon => "Icon",
        }
    }

    pub fn node(self) -> Value {
        match self {
            Self::Text => json!({ "type": "text", "text": "Text", "textStyle": "body" }),
            Self::Stack => json!({ "type": "box", "layout": "row", "gap": 8, "align": "center" }),
            Self::Button => json!({
                "type": "box", "role": "button", "layout": "row", "width": "hug", "padding": [10, 16],
                "radius": 8, "fill": "primary", "align": "center", "justify": "center",
                "children": [{ "type": "text", "text": "Button", "textStyle": "label", "color": "onPrimary" }]
            }),
            Self::Input => json!({
                "type": "box", "role": "input", "layout": "row", "padding": [10, 12], "radius": 8,
                "fill": "surface", "stroke": "border", "align": "center",
                "children": [{ "type": "text", "text": "Placeholder", "color": "muted" }]
            }),
            Self::Card => json!({
                "type": "box", "role": "card", "padding": 16, "gap": 8, "radius": 12, "fill": "surface",
                "stroke": "border", "shadow": "sm",
                "children": [
                    { "type": "text", "text": "Card title", "textStyle": "subheading" },
                    { "type": "text", "text": "Supporting text", "color": "muted" }
                ]
            }),
            Self::Image => {
                json!({ "type": "image", "width": 240, "height": 160, "radius": 8, "alt": "" })
            }
            Self::Icon => json!({ "type": "icon", "icon": "star", "color": "text" }),
        }
    }
}

/// A new design frame's screen: a heading, a line of detail and its action.
pub fn starter(heading: &str, action: &str) -> Value {
    json!({
        "type": "box", "role": "screen", "width": 1280, "height": 960, "layout": "column",
        "padding": [64, 96], "gap": 16, "fill": "background",
        "children": [
            { "type": "text", "role": "heading", "text": heading, "textStyle": "display" },
            { "type": "text", "role": "paragraph", "text": "Describe what this screen is for.", "textStyle": "body", "color": "muted" },
            {
                "type": "box", "role": "button", "layout": "row", "width": "hug", "padding": [12, 20],
                "radius": 8, "fill": "primary", "align": "center",
                "children": [{ "type": "text", "text": action, "textStyle": "label", "color": "onPrimary" }]
            }
        ]
    })
}

/* What the inspector edits ------------------------------------------------- */

/// How a property is edited and read back from a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropKind {
    Text,
    Number,
    /// A number, `hug` or `fill`.
    Length,
    /// One number or two to four, in CSS order.
    Padding,
    /// A token name or a hex colour.
    Colour,
    /// One of a few values.
    Choice(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prop {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: PropKind,
}

const fn prop(key: &'static str, label: &'static str, kind: PropKind) -> Prop {
    Prop { key, label, kind }
}

pub const LAYOUTS: &[&str] = &["column", "row", "free"];
pub const ALIGNS: &[&str] = &["start", "center", "end"];
pub const JUSTIFIES: &[&str] = &["start", "center", "end", "between"];
pub const SHADOWS: &[&str] = &["none", "sm", "md", "lg"];
/// `strokeSides`: every edge, one, or a pair (`x` left and right, `y` top and bottom).
pub const STROKE_SIDES: &[&str] = &["all", "top", "right", "bottom", "left", "x", "y"];

/// The edges a `strokeSides` value draws, as top, right, bottom, left; all of
/// them when it is missing or unknown.
pub fn stroke_sides(value: Option<&str>) -> [bool; 4] {
    match value {
        Some("top") => [true, false, false, false],
        Some("right") => [false, true, false, false],
        Some("bottom") => [false, false, true, false],
        Some("left") => [false, false, false, true],
        Some("x") => [false, true, false, true],
        Some("y") => [true, false, true, false],
        _ => [true; 4],
    }
}

/// The inspector's groups of properties for an element, by what it is and
/// where it sits.
pub fn props(node: &Node, in_free_box: bool) -> Vec<(&'static str, Vec<Prop>)> {
    use PropKind::*;
    let mut groups = Vec::new();
    let mut element = vec![prop("name", "Name", Text), prop("role", "Role", Text)];
    match node.kind {
        Kind::Text => element.insert(0, prop("text", "Text", Text)),
        Kind::Image => {
            element.insert(0, prop("src", "Image URL", Text));
            element.insert(1, prop("alt", "Alt text", Text));
        }
        Kind::Icon => element.insert(0, prop("icon", "Icon", Text)),
        Kind::Box => {}
    }
    groups.push(("Element", element));
    let mut size = vec![
        prop("width", "Width", Length),
        prop("height", "Height", Length),
    ];
    if in_free_box {
        size.push(prop("x", "X", Number));
        size.push(prop("y", "Y", Number));
    }
    groups.push(("Size", size));
    if node.is_box() {
        groups.push((
            "Auto layout",
            vec![
                prop("layout", "Direction", Choice(LAYOUTS)),
                prop("gap", "Gap", Number),
                prop("padding", "Padding", Padding),
                prop("align", "Align", Choice(ALIGNS)),
                prop("justify", "Justify", Choice(JUSTIFIES)),
            ],
        ));
    }
    if node.kind == Kind::Text {
        groups.push((
            "Type",
            vec![
                prop("textStyle", "Style", Text),
                prop("color", "Colour", Colour),
                prop("fontSize", "Size", Number),
                prop("fontWeight", "Weight", Number),
                prop("textAlign", "Align", Choice(ALIGNS)),
            ],
        ));
    }
    if node.kind == Kind::Icon {
        groups.push((
            "Type",
            vec![
                prop("color", "Colour", Colour),
                prop("fontSize", "Size", Number),
            ],
        ));
    }
    if node.is_box() || node.kind == Kind::Image {
        groups.push((
            "Fill and stroke",
            vec![
                prop("fill", "Fill", Colour),
                prop("stroke", "Stroke", Colour),
                prop("radius", "Radius", Number),
                prop("strokeWidth", "Stroke width", Number),
                prop("strokeSides", "Stroke sides", Choice(STROKE_SIDES)),
                prop("shadow", "Shadow", Choice(SHADOWS)),
            ],
        ));
    }
    groups
}

/// What a property's field shows for an element.
pub fn field_text(node: &Node, key: &str) -> String {
    match node.raw.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.to_string())
            .collect::<Vec<_>>()
            .join(" "),
        Some(other) => other.to_string(),
    }
}

/// What a property's choice shows: the value written, else its default.
pub fn choice_value(node: &Node, key: &str, choices: &[&'static str]) -> usize {
    let written = field_text(node, key);
    choices.iter().position(|c| *c == written).unwrap_or(0)
}

/// A field's text as the property's value: `null` when emptied, an error
/// sentence when it is not one.
pub fn parse_field(prop: Prop, input: &str) -> Result<Value, String> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(Value::Null);
    }
    let number = |text: &str| {
        text.parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("{} is a number.", prop.label))
    };
    match prop.kind {
        PropKind::Text | PropKind::Choice(_) => Ok(json!(input)),
        PropKind::Number => {
            let n = number(input)?;
            Ok(if n.fract() == 0. {
                json!(n as i64)
            } else {
                json!(n)
            })
        }
        PropKind::Length => match input {
            "hug" | "fill" => Ok(json!(input)),
            _ => number(input)
                .map(|n| json!(n.max(0.)))
                .map_err(|_| format!("{} is a number, hug or fill.", prop.label)),
        },
        PropKind::Padding => {
            let sides = input
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|part| !part.is_empty())
                .map(number)
                .collect::<Result<Vec<f64>, String>>()
                .map_err(|_| format!("{} is one to four numbers.", prop.label))?;
            match sides.len() {
                1 => Ok(json!(sides[0])),
                2..=4 => Ok(json!(sides)),
                _ => Err(format!("{} is one to four numbers.", prop.label)),
            }
        }
        PropKind::Colour => {
            let ok = Colour::hex(input).is_some()
                || (input
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                    && input.chars().all(|c| c.is_ascii_alphanumeric()));
            if ok {
                Ok(json!(input))
            } else {
                Err(format!("{} is a token name or a hex colour.", prop.label))
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_stroke_draws_every_edge_unless_its_sides_say_otherwise() {
        let sides = |value: Value| Node::read(&value).unwrap().stroke_sides;
        assert_eq!(sides(json!({ "type": "box" })), [true; 4]);
        assert_eq!(sides(json!({ "type": "box", "strokeSides": "bottom" })), [false, false, true, false]);
        assert_eq!(sides(json!({ "type": "box", "strokeSides": "x" })), [false, true, false, true]);
        assert_eq!(sides(json!({ "type": "box", "strokeSides": "diagonal" })), [true; 4]);
        assert_eq!(glyph("arrow-up"), "↑");
    }

    pub fn tokens() -> Tokens {
        serde_json::from_value(json!({
            "colors": { "background": "#ffffff", "text": "#111111", "muted": "#777777", "primary": "#2f54d4", "onPrimary": "#ffffff" },
            "type": {
                "title": { "size": 28, "lineHeight": 36, "weight": 700 },
                "body": { "size": 15, "lineHeight": 22, "weight": 400 },
                "label": { "size": 13, "lineHeight": 18, "weight": 500 }
            },
            "grid": 4, "minTarget": 24, "contrast": { "body": 4.5, "large": 3 }
        }))
        .unwrap()
    }

    #[test]
    fn an_element_tree_reads_leniently() {
        let design = Design::read(&json!({
            "id": "root", "type": "box", "width": 390, "height": "fill", "padding": [8, 16], "layout": "row",
            "children": [
                { "id": "t", "type": "text", "text": "Hello", "width": "hug" },
                "not an element",
                { "id": "b", "type": "nonsense", "role": "iconButton", "radius": -3 }
            ]
        }))
        .unwrap();
        let root = &design.root;
        assert_eq!(root.width, Size::Fixed(390.));
        assert_eq!(root.height, Size::Fill);
        assert_eq!(root.padding, [8., 16., 8., 16.]);
        assert_eq!(root.layout, Layout::Row);
        assert_eq!(root.children.len(), 2, "what is not an element is dropped");
        assert_eq!(root.children[1].kind, Kind::Box, "an unknown type is a box");
        assert_eq!(root.children[1].radius, 0.);
        assert_eq!(root.children[1].label(), "Icon button");
        assert_eq!(root.children[0].label(), "Text · Hello");
        assert_eq!(root.path("t").unwrap().len(), 2);
        assert_eq!(root.outline().len(), 3);
        assert!(Design::read(&json!("x")).is_none());
        assert_ne!(
            design.fingerprint,
            Design::read(&json!({ "type": "box" })).unwrap().fingerprint
        );
    }

    #[test]
    fn padding_follows_the_css_shorthand() {
        assert_eq!(padding(Some(&json!(4))), [4.; 4]);
        assert_eq!(padding(Some(&json!([1, 2, 3]))), [1., 2., 3., 2.]);
        assert_eq!(padding(Some(&json!([1, 2, 3, 4]))), [1., 2., 3., 4.]);
        assert_eq!(padding(None), [0.; 4]);
    }

    #[test]
    fn colours_are_tokens_or_hex_and_contrast_is_wcag() {
        let tokens = tokens();
        assert_eq!(tokens.colour(Some("primary")), Colour::hex("#2f54d4"));
        assert_eq!(tokens.colour(Some("#fff")), Some(Colour::WHITE));
        assert_eq!(tokens.colour(Some("nope")), None);
        assert_eq!(Colour::hex("#00000080").unwrap().a, 128. / 255.);
        assert_eq!(Colour::hex("#ff0000").unwrap().rgba(), 0xff0000ff);
        let black = Colour::hex("#000").unwrap();
        assert!((contrast(black, Colour::WHITE) - 21.).abs() < 0.01);
        assert!((contrast(Colour::hex("#777777").unwrap(), Colour::WHITE) - 4.48).abs() < 0.01);
    }

    #[test]
    fn a_text_face_comes_from_its_style_with_overrides() {
        let tokens = tokens();
        let mut node = Node::read(&json!({ "type": "text", "textStyle": "title" })).unwrap();
        assert_eq!(
            tokens.face(&node),
            Face {
                size: 28.,
                line_height: 36.,
                weight: 700
            }
        );
        node.font_size = Some(56.);
        assert_eq!(
            tokens.face(&node).line_height,
            72.,
            "the style's leading is kept"
        );
        node.text_style = None;
        node.font_size = None;
        assert_eq!(tokens.face(&node).size, 15., "body by default");
        assert_eq!(tokens.scale_sizes(), vec![13., 15., 28.]);
        assert_eq!(tokens.style_names(), ["title", "body", "label"]);
    }

    #[test]
    fn edits_are_worded_as_node_operations() {
        assert_eq!(
            update("f", "n", "text", json!("Hi")),
            json!({ "op": "node.update", "frame": "f", "node": "n", "set": { "text": "Hi" } })
        );
        assert_eq!(add("f", "root", json!({}), Some(2))["index"], 2);
        assert!(add("f", "root", json!({}), None).get("index").is_none());
        assert_eq!(move_to("f", "n", "p", 0)["op"], "node.move");
        assert_eq!(remove("f", "n")["node"], "n");
        for insert in Insert::ALL {
            assert!(Node::read(&insert.node()).is_some(), "{insert:?}");
        }
        let start = Node::read(&starter("Welcome", "Continue")).unwrap();
        assert_eq!(start.children[0].text, "Welcome");
        assert!(start.children[2].is_interactive());
    }

    #[test]
    fn fields_read_back_as_property_values() {
        let p = |key, kind| Prop {
            key,
            label: "Gap",
            kind,
        };
        assert_eq!(parse_field(p("gap", PropKind::Number), "12"), Ok(json!(12)));
        assert_eq!(parse_field(p("gap", PropKind::Number), ""), Ok(Value::Null));
        assert!(parse_field(p("gap", PropKind::Number), "a").is_err());
        assert_eq!(
            parse_field(p("width", PropKind::Length), "fill"),
            Ok(json!("fill"))
        );
        assert_eq!(
            parse_field(p("padding", PropKind::Padding), "8 16"),
            Ok(json!([8., 16.]))
        );
        assert_eq!(
            parse_field(p("padding", PropKind::Padding), "8"),
            Ok(json!(8.))
        );
        assert!(parse_field(p("padding", PropKind::Padding), "1 2 3 4 5").is_err());
        assert_eq!(
            parse_field(p("fill", PropKind::Colour), "#fff"),
            Ok(json!("#fff"))
        );
        assert_eq!(
            parse_field(p("fill", PropKind::Colour), "primary"),
            Ok(json!("primary"))
        );
        assert!(parse_field(p("fill", PropKind::Colour), "url(x)").is_err());
        let node =
            Node::read(&json!({ "type": "box", "padding": [8, 16], "layout": "row" })).unwrap();
        assert_eq!(field_text(&node, "padding"), "8 16");
        assert_eq!(choice_value(&node, "layout", LAYOUTS), 1);
        assert_eq!(choice_value(&node, "align", ALIGNS), 0);
        let groups: Vec<_> = props(&node, false)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(
            groups,
            ["Element", "Size", "Auto layout", "Fill and stroke"]
        );
    }
}
