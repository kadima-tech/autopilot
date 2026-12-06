//! A design frame's element tree: the screen as editable elements, the way a
//! Figma or Framer frame is built, rather than a page or a picture.
//!
//! - Four element types. A `box` is a container with auto-layout (a column,
//!   a row, or free placement by x/y), padding, gap, alignment, fill, stroke,
//!   radius and shadow. `text`, `image` and `icon` are the leaves.
//! - A `role` says what an element is in the interface (a button, an input,
//!   a card, the navigation…), so the design rules know what they check.
//! - Sizes are points, "hug" or "fill". Colours are a token name from
//!   [`design_tokens`] or a hex colour; text takes a style from the type scale.
//!
//! This is the strict write side the server applies operations with; the
//! native app's canvas reads trees leniently for drawing.

use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub const NODE_TYPES: [&str; 4] = ["box", "text", "image", "icon"];
pub const NODE_ROLES: [&str; 42] = [
    "screen", "section", "header", "footer", "nav", "sidebar", "toolbar", "card", "list", "listItem", "grid", "heading", "paragraph", "label", "link", "button", "iconButton", "input", "textarea", "select", "checkbox", "radio",
    "toggle", "slider", "tabs", "tab", "badge", "chip", "avatar", "divider", "image", "icon", "dialog", "menu", "menuItem", "toast", "tooltip", "table", "row", "cell", "progress", "spacer",
];
/// Which edges a stroke draws: all, one, or a pair (`x` left and right, `y` top and bottom).
pub const STROKE_SIDES: [&str; 7] = ["all", "top", "right", "bottom", "left", "x", "y"];
pub const TEXT_STYLES: [&str; 7] = ["display", "title", "heading", "subheading", "body", "label", "caption"];
pub const LAYOUTS: [&str; 3] = ["column", "row", "free"];
pub const ALIGNS: [&str; 3] = ["start", "center", "end"];
pub const JUSTIFIES: [&str; 4] = ["start", "center", "end", "between"];
pub const SHADOWS: [&str; 4] = ["none", "sm", "md", "lg"];

/// The default screen size of a design frame: the app's 1280×960 window.
pub const DESIGN_WIDTH: f64 = 1280.0;
pub const DESIGN_HEIGHT: f64 = 960.0;
pub const MAX_NODES: usize = 1_500;
pub const MAX_DEPTH: usize = 24;
pub const MAX_NODE_TEXT: usize = 2_000;
const MAX_CHILDREN: usize = 500;

/// The design system the canvas's design frames use: colour roles, the type
/// scale, the spacing grid, radii and target sizes. The app draws token names
/// with these and checks designs against them; the agent is told them.
pub fn design_tokens() -> Value {
    json!({
        "colors": {
            "background": "#f6f7f9",
            "surface": "#ffffff",
            "surfaceAlt": "#eef1f5",
            "text": "#141a24",
            "muted": "#596273",
            "border": "#d9dee6",
            "primary": "#2f54d4",
            "onPrimary": "#ffffff",
            "accent": "#7a4ef0",
            "danger": "#c4323a",
            "success": "#1d8248",
            "warning": "#a8670e",
        },
        "type": {
            "display": { "size": 40, "lineHeight": 48, "weight": 700 },
            "title": { "size": 28, "lineHeight": 36, "weight": 700 },
            "heading": { "size": 20, "lineHeight": 28, "weight": 600 },
            "subheading": { "size": 16, "lineHeight": 24, "weight": 600 },
            "body": { "size": 15, "lineHeight": 22, "weight": 400 },
            "label": { "size": 13, "lineHeight": 18, "weight": 500 },
            "caption": { "size": 12, "lineHeight": 16, "weight": 400 },
        },
        "grid": 4,
        "radius": { "sm": 4, "md": 8, "lg": 12, "full": 999 },
        "minTarget": 24,
        "contrast": { "body": 4.5, "large": 3 },
    })
}

/// The element model, worded once for the agent's instructions and the tools' usage.
pub fn design_guide() -> String {
    let tokens = design_tokens();
    let colours: Vec<&str> = tokens["colors"].as_object().map(|colours| colours.keys().map(String::as_str).collect()).unwrap_or_default();
    [
        format!("Design frames (kind \"design\") are screens built from elements, drawn natively and editable one element at a time; prefer them to HTML. A frame's design is its root element: a box with width and height (default {DESIGN_WIDTH}×{DESIGN_HEIGHT}). Any width works if consistent; a long page gets its full height (or \"hug\")."),
        format!("An element is {{id, type:\"box\"|\"text\"|\"image\"|\"icon\", role?, name?, …props, children? (boxes only)}}. Box: layout \"column\"|\"row\"|\"free\" (free places children by x,y), gap, padding (n | [v,h] | [t,r,b,l]), align (cross axis) and justify (\"start\"|\"center\"|\"end\"|\"between\"), fill, stroke, strokeWidth, strokeSides ({}: a divider line or a tab underline is a stroke on one side), radius, shadow \"sm\"|\"md\"|\"lg\", clip. Text: text, textStyle ({}), or fontSize/fontWeight/lineHeight, color, textAlign. Image: src (URL or data URI), alt, fit. Icon: icon (a name such as search, plus, close, check, menu, user, settings, arrow-right, arrow-up, caret-down, dot, refresh, branch), color.", STROKE_SIDES.join("|"), TEXT_STYLES.join("|")),
        format!("width and height are points, \"hug\" or \"fill\"; in a column, children fill its width unless given one. role says what an element is ({}…): build a button as a box with role \"button\" holding a text, an input as a box with role \"input\" holding placeholder text.", NODE_ROLES[..24].join(", ")),
        format!("Colours are a token ({}) or hex. Keep spacing on the {}pt grid, text on the type scale, contrast at WCAG AA and targets at least {}pt; the Canvas view flags what breaks these rules.", colours.join(", "), tokens["grid"], tokens["minTarget"]),
        "Change single elements with node.add, node.update, node.move and node.remove rather than resending the whole design.".to_string(),
    ]
    .join(" ")
}

/// A refusal worded for whoever changed the design.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignError(pub String);

impl std::fmt::Display for DesignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One way a value did not match its schema, at a path like `ops.0.node.width`.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub path: Vec<String>,
    pub message: String,
}

impl Issue {
    pub fn new(path: &[String], message: impl Into<String>) -> Issue {
        Issue { path: path.to_vec(), message: message.into() }
    }

    pub fn at(mut self, prefix: &str) -> Issue {
        self.path.insert(0, prefix.to_string());
        self
    }
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path.join("."), self.message)
    }
}

pub(crate) fn child(path: &[String], key: &str) -> Vec<String> {
    let mut next = path.to_vec();
    next.push(key.to_string());
    next
}

/// `id`: 1 to 64 letters, digits, '.', '_', ':' or '-', trimmed.
pub(crate) fn parse_id(value: &Value, path: &[String]) -> Result<String, Issue> {
    let text = value.as_str().ok_or_else(|| Issue::new(path, "Expected a string"))?.trim();
    if text.is_empty() || text.encode_utf16().count() > 64 {
        return Err(Issue::new(path, "Use 1 to 64 characters"));
    }
    if !text.chars().all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c)) {
        return Err(Issue::new(path, "Use letters, digits, '.', '_', ':' or '-'"));
    }
    Ok(text.to_string())
}

fn number_in(value: &Value, path: &[String], min: f64, max: f64) -> Result<Value, Issue> {
    let number = value.as_f64().filter(|number| number.is_finite()).ok_or_else(|| Issue::new(path, "Expected a number"))?;
    if number < min || number > max {
        return Err(Issue::new(path, format!("Use a number from {min} to {max}")));
    }
    Ok(value.clone())
}

fn one_of(value: &Value, path: &[String], options: &[&str]) -> Result<Value, Issue> {
    match value.as_str() {
        Some(text) if options.contains(&text) => Ok(value.clone()),
        _ => Err(Issue::new(path, format!("Use one of {}", options.join(", ")))),
    }
}

fn string_max(value: &Value, path: &[String], max: usize, trim: bool) -> Result<Value, Issue> {
    let text = value.as_str().ok_or_else(|| Issue::new(path, "Expected a string"))?;
    let text = if trim { text.trim() } else { text };
    if text.encode_utf16().count() > max {
        return Err(Issue::new(path, format!("Use at most {max} characters")));
    }
    Ok(Value::String(text.to_string()))
}

fn colour(value: &Value, path: &[String]) -> Result<Value, Issue> {
    let text = string_max(value, path, 40, true)?;
    let text = text.as_str().unwrap_or_default();
    let hex = text.strip_prefix('#').is_some_and(|digits| (3..=8).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_hexdigit()));
    let token = text.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && text.chars().all(|c| c.is_ascii_alphanumeric());
    if hex || token {
        Ok(Value::String(text.to_string()))
    } else {
        Err(Issue::new(path, "Use a token name or a hex colour"))
    }
}

fn length(value: &Value, path: &[String]) -> Result<Value, Issue> {
    match value {
        Value::String(text) if text == "hug" || text == "fill" => Ok(value.clone()),
        _ => number_in(value, path, 0.0, 10_000.0).map_err(|_| Issue::new(path, "Use a number from 0 to 10000, \"hug\" or \"fill\"")),
    }
}

fn boolean(value: &Value, path: &[String]) -> Result<Value, Issue> {
    value.as_bool().map(Value::Bool).ok_or_else(|| Issue::new(path, "Expected a boolean"))
}

/// Every property an element may carry, checked and normalised; `None` for a key that is not one.
fn node_prop(key: &str, value: &Value, path: &[String]) -> Option<Result<Value, Issue>> {
    Some(match key {
        "name" => string_max(value, path, 80, true),
        "role" => one_of(value, path, &NODE_ROLES),
        "hidden" | "clip" => boolean(value, path),
        "opacity" => number_in(value, path, 0.0, 1.0),
        "width" | "height" => length(value, path),
        "x" | "y" => number_in(value, path, -10_000.0, 10_000.0),
        "layout" => one_of(value, path, &LAYOUTS),
        "gap" => number_in(value, path, 0.0, 1_000.0),
        "padding" => match value {
            Value::Array(sides) if (1..=4).contains(&sides.len()) => sides.iter().enumerate().map(|(index, side)| number_in(side, &child(path, &index.to_string()), 0.0, 1_000.0)).collect::<Result<Vec<_>, _>>().map(Value::Array),
            Value::Array(_) => Err(Issue::new(path, "Use 1 to 4 sides")),
            _ => number_in(value, path, 0.0, 1_000.0),
        },
        "align" | "textAlign" => one_of(value, path, &ALIGNS),
        "justify" => one_of(value, path, &JUSTIFIES),
        "fill" | "stroke" | "color" => colour(value, path),
        "strokeWidth" => number_in(value, path, 0.0, 50.0),
        "strokeSides" => one_of(value, path, &STROKE_SIDES),
        "radius" => number_in(value, path, 0.0, 999.0),
        "shadow" => one_of(value, path, &SHADOWS),
        "text" => string_max(value, path, MAX_NODE_TEXT, false),
        "textStyle" => one_of(value, path, &TEXT_STYLES),
        "fontSize" => number_in(value, path, 4.0, 400.0),
        "fontWeight" => number_in(value, path, 100.0, 900.0).and_then(|weight| if weight.as_f64().is_some_and(|w| w.fract() == 0.0) { Ok(weight) } else { Err(Issue::new(path, "Use a whole number")) }),
        "lineHeight" => number_in(value, path, 4.0, 600.0),
        "src" => string_max(value, path, 2_000_000, false),
        "alt" => string_max(value, path, 200, false),
        "fit" => one_of(value, path, &["cover", "contain"]),
        "icon" => string_max(value, path, 40, true),
        _ => return None,
    })
}

/// `DesignNode`: an element and its children, checked; keys that are not properties are dropped.
pub fn parse_node(value: &Value, path: &[String]) -> Result<Value, Issue> {
    let object = value.as_object().ok_or_else(|| Issue::new(path, "Expected an element object"))?;
    let mut node = Map::new();
    if let Some(id) = object.get("id") {
        node.insert("id".into(), Value::String(parse_id(id, &child(path, "id"))?));
    }
    let kind = object.get("type").ok_or_else(|| Issue::new(&child(path, "type"), "Required"))?;
    node.insert("type".into(), one_of(kind, &child(path, "type"), &NODE_TYPES)?);
    for (key, value) in object {
        if let Some(parsed) = node_prop(key, value, &child(path, key)) {
            node.insert(key.clone(), parsed?);
        }
    }
    if let Some(children) = object.get("children") {
        let list = children.as_array().ok_or_else(|| Issue::new(&child(path, "children"), "Expected an array"))?;
        if list.len() > MAX_CHILDREN {
            return Err(Issue::new(&child(path, "children"), format!("At most {MAX_CHILDREN} children")));
        }
        let parsed = list.iter().enumerate().map(|(index, item)| parse_node(item, &child(&child(path, "children"), &index.to_string()))).collect::<Result<Vec<_>, _>>()?;
        node.insert("children".into(), Value::Array(parsed));
    }
    Ok(Value::Object(node))
}

/// `NodeChanges`: what `node.update` may change, any property, `null` to clear it; any other key is refused.
pub fn parse_changes(value: &Value, path: &[String]) -> Result<Map<String, Value>, Issue> {
    let object = value.as_object().ok_or_else(|| Issue::new(path, "Expected an object"))?;
    let mut changes = Map::new();
    for (key, value) in object {
        let at = child(path, key);
        let parsed = if value.is_null() { Ok(Value::Null) } else { node_prop(key, value, &at).unwrap_or_else(|| Err(Issue::new(&at, format!("Unrecognized key: \"{key}\"")))) };
        changes.insert(key.clone(), parsed?);
    }
    Ok(changes)
}

/// Every element of a tree, parents before children, with its depth.
fn walk<'a>(node: &'a Value, depth: usize, visit: &mut dyn FnMut(&'a Value, usize)) {
    visit(node, depth);
    for item in node.get("children").and_then(Value::as_array).into_iter().flatten() {
        walk(item, depth + 1, visit);
    }
}

fn walk_mut(node: &mut Value, visit: &mut dyn FnMut(&mut Value)) {
    visit(node);
    if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
        for item in children {
            walk_mut(item, visit);
        }
    }
}

fn id_of(node: &Value) -> Option<&str> {
    node.get("id").and_then(Value::as_str)
}

/// Give every element an id unique in its tree, keeping the ones it has, and
/// check the tree's size and depth. `taken` holds ids already used by a tree
/// the elements are added to.
pub fn normalise(root: &Value, taken: &mut HashSet<String>) -> Result<Value, DesignError> {
    let mut problem = None;
    let mut count = 0;
    walk(root, 0, &mut |node, depth| {
        count += 1;
        if problem.is_some() {
            return;
        }
        let kind = node["type"].as_str().unwrap_or_default();
        if depth > MAX_DEPTH {
            problem = Some(format!("A design is at most {MAX_DEPTH} elements deep."));
        } else if let Some(id) = id_of(node).filter(|id| !taken.insert(id.to_string())) {
            problem = Some(format!("The element id \"{id}\" is used twice in the frame."));
        } else if node.get("children").is_some() && kind != "box" {
            problem = Some(format!("Only a box holds other elements; \"{}\" is a {kind}.", id_of(node).unwrap_or(kind)));
        }
    });
    if let Some(problem) = problem {
        return Err(DesignError(problem));
    }
    if count > MAX_NODES {
        return Err(DesignError(format!("A design frame holds at most {MAX_NODES} elements.")));
    }
    let mut tree = root.clone();
    walk_mut(&mut tree, &mut |node| {
        if id_of(node).is_some() {
            return;
        }
        let base = node.get("role").and_then(Value::as_str).or_else(|| node["type"].as_str()).unwrap_or("box").to_string();
        let mut n = 1;
        while taken.contains(&format!("{base}_{n}")) {
            n += 1;
        }
        let id = format!("{base}_{n}");
        taken.insert(id.clone());
        node["id"] = Value::String(id);
    });
    Ok(tree)
}

/// A frame's design as stored: an element tree whose root is a box with a fixed screen size.
pub fn design_root(node: &Value) -> Result<Value, DesignError> {
    if node["type"] != "box" {
        return Err(DesignError("A design's root element is a box: the screen.".into()));
    }
    let mut root = normalise(node, &mut HashSet::new())?;
    if !root["width"].is_number() {
        root["width"] = json!(DESIGN_WIDTH as i64);
    }
    // A page may be any height, or "hug" to be as tall as its content (a scrolling page).
    if !root["height"].is_number() && root["height"] != "hug" {
        root["height"] = json!(DESIGN_HEIGHT as i64);
    }
    Ok(root)
}

fn ids(root: &Value) -> HashSet<String> {
    let mut found = HashSet::new();
    walk(root, 0, &mut |node, _| {
        if let Some(id) = id_of(node) {
            found.insert(id.to_string());
        }
    });
    found
}

/// The path of child indexes to the element `id`, or the refusal.
fn locate(root: &Value, id: &str) -> Result<Vec<usize>, DesignError> {
    fn go(node: &Value, id: &str, trail: &mut Vec<usize>) -> bool {
        if id_of(node) == Some(id) {
            return true;
        }
        for (index, item) in node.get("children").and_then(Value::as_array).into_iter().flatten().enumerate() {
            trail.push(index);
            if go(item, id, trail) {
                return true;
            }
            trail.pop();
        }
        false
    }
    let mut trail = Vec::new();
    if go(root, id, &mut trail) {
        Ok(trail)
    } else {
        Err(DesignError(format!("The frame has no element \"{id}\".")))
    }
}

fn at_mut<'a>(root: &'a mut Value, trail: &[usize]) -> &'a mut Value {
    trail.iter().fold(root, |node, index| &mut node["children"][*index])
}

fn into_box<'a>(tree: &'a mut Value, parent: &str) -> Result<&'a mut Vec<Value>, DesignError> {
    let trail = locate(tree, parent)?;
    let target = at_mut(tree, &trail);
    let kind = target["type"].as_str().unwrap_or_default().to_string();
    if kind != "box" {
        return Err(DesignError(format!("Elements go into a box; \"{parent}\" is a {kind}.")));
    }
    if !target["children"].is_array() {
        target["children"] = json!([]);
    }
    Ok(target["children"].as_array_mut().expect("children is an array"))
}

fn count_check(root: &Value) -> Result<(), DesignError> {
    let mut count = 0;
    walk(root, 0, &mut |_, _| count += 1);
    if count > MAX_NODES {
        return Err(DesignError(format!("A design frame holds at most {MAX_NODES} elements.")));
    }
    Ok(())
}

/// Add `node` (and its children) into `parent` at `index`, or last.
pub fn add_node(root: &Value, parent: &str, node: &Value, index: Option<usize>) -> Result<Value, DesignError> {
    let mut tree = root.clone();
    let added = normalise(node, &mut ids(&tree))?;
    let children = into_box(&mut tree, parent)?;
    let at = index.unwrap_or(children.len()).min(children.len());
    children.insert(at, added);
    count_check(&tree)?;
    Ok(tree)
}

/// Change an element's properties; `null` clears one.
pub fn update_node(root: &Value, id: &str, changes: &Map<String, Value>) -> Result<Value, DesignError> {
    let mut tree = root.clone();
    let trail = locate(&tree, id)?;
    let node = at_mut(&mut tree, &trail);
    for (key, value) in changes {
        match (value, node.as_object_mut()) {
            (Value::Null, Some(object)) => {
                object.remove(key);
            }
            (_, Some(object)) => {
                object.insert(key.clone(), value.clone());
            }
            _ => {}
        }
    }
    if trail.is_empty() {
        design_root(node)?;
    }
    Ok(tree)
}

pub fn remove_node(root: &Value, id: &str) -> Result<Value, DesignError> {
    let mut tree = root.clone();
    let trail = locate(&tree, id)?;
    let Some((last, parent)) = trail.split_last() else { return Err(DesignError("The screen itself cannot be removed; remove the frame instead.".into())) };
    at_mut(&mut tree, parent)["children"].as_array_mut().expect("a parent has children").remove(*last);
    Ok(tree)
}

/// Move an element into `parent` at `index` (or last), keeping its children.
pub fn move_node(root: &Value, id: &str, parent: &str, index: Option<usize>) -> Result<Value, DesignError> {
    let mut tree = root.clone();
    let trail = locate(&tree, id)?;
    let Some((last, from)) = trail.split_last() else { return Err(DesignError("The screen itself cannot be moved.".into())) };
    if locate(at_mut(&mut tree, &trail), parent).is_ok() {
        return Err(DesignError("An element cannot be moved into itself.".into()));
    }
    let target = locate(&tree, parent)?;
    let kind = at_mut(&mut tree, &target)["type"].as_str().unwrap_or_default().to_string();
    if kind != "box" {
        return Err(DesignError(format!("Elements go into a box; \"{parent}\" is a {kind}.")));
    }
    let node = at_mut(&mut tree, from)["children"].as_array_mut().expect("a parent has children").remove(*last);
    let children = into_box(&mut tree, parent)?;
    let at = index.unwrap_or(children.len()).min(children.len());
    children.insert(at, node);
    Ok(tree)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Value {
        design_root(&json!({ "type": "box", "role": "screen", "children": [
            { "type": "text", "text": "Hello" },
            { "id": "actions", "type": "box", "layout": "row", "children": [{ "type": "box", "role": "button", "children": [{ "type": "text", "text": "Go" }] }] },
        ] }))
        .unwrap()
    }

    #[test]
    fn a_root_gets_the_screen_size_and_every_element_an_id() {
        let root = screen();
        assert_eq!((root["width"].as_i64(), root["height"].as_i64()), (Some(1280), Some(960)));
        assert_eq!(root["id"], "screen_1");
        assert_eq!(root["children"][0]["id"], "text_1");
        assert_eq!(root["children"][1]["children"][0]["id"], "button_1");
        assert_eq!(design_root(&json!({ "type": "box", "height": "hug" })).unwrap()["height"], "hug");
        assert!(design_root(&json!({ "type": "text" })).is_err());
    }

    #[test]
    fn elements_are_added_changed_moved_and_removed_by_id() {
        let root = screen();
        let added = add_node(&root, "actions", &json!({ "type": "box", "role": "button" }), Some(0)).unwrap();
        assert_eq!(added["children"][1]["children"][0]["id"], "button_2");
        let changes = parse_changes(&json!({ "fill": "primary", "name": null }), &[]).unwrap();
        let updated = update_node(&added, "button_2", &changes).unwrap();
        assert_eq!(updated["children"][1]["children"][0]["fill"], "primary");
        let moved = move_node(&updated, "button_2", "screen_1", None).unwrap();
        assert_eq!(moved["children"][2]["id"], "button_2");
        assert_eq!(remove_node(&moved, "button_2").unwrap()["children"].as_array().unwrap().len(), 2);
        assert_eq!(add_node(&root, "text_1", &json!({ "type": "text" }), None).unwrap_err().0, "Elements go into a box; \"text_1\" is a text.");
        assert_eq!(move_node(&root, "actions", "button_1", None).unwrap_err().0, "An element cannot be moved into itself.");
        assert!(remove_node(&root, "screen_1").is_err());
        assert_eq!(update_node(&root, "nope", &Map::new()).unwrap_err().0, "The frame has no element \"nope\".");
    }

    #[test]
    fn an_element_is_checked_and_unknown_keys_dropped() {
        let node = parse_node(&json!({ "type": "box", "fill": "#fff", "padding": [8, 16], "bogus": 1, "name": "  Card " }), &[]).unwrap();
        assert_eq!(node, json!({ "type": "box", "fill": "#fff", "padding": [8, 16], "name": "Card" }));
        assert!(parse_node(&json!({ "type": "box", "fill": "not a colour" }), &[]).is_err());
        assert!(parse_node(&json!({ "type": "circle" }), &[]).is_err());
        assert!(parse_node(&json!({ "type": "box", "width": "auto" }), &[]).is_err());
        assert!(parse_changes(&json!({ "bogus": 1 }), &[]).unwrap_err().message.contains("Unrecognized key"));
        let duplicate = json!({ "type": "box", "id": "a", "children": [{ "type": "text", "id": "a" }] });
        assert_eq!(design_root(&duplicate).unwrap_err().0, "The element id \"a\" is used twice in the frame.");
    }
}
