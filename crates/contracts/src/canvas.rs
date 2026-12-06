//! The design canvas: one document per project that the user and the agent
//! edit with the same operations.
//!
//! - Rooms group frames. The `app` room is the application as it is;
//!   `proposal` rooms are design-shotgun directions for one feature: the
//!   agent proposes several, the user makes one current, combines frames
//!   from several into a new one, and adds the chosen one to the app.
//! - Frames are screens: a heading, a detail line and one action whose link
//!   (`next`) is the flow to the next frame. A design frame carries the
//!   screen as an element tree ([`crate::canvas_design`]); a frame may
//!   instead carry a full HTML page or an image.
//! - Every change is an operation batch. The user's batches apply at once.
//!   The agent's apply at once only when they stay inside its own
//!   uncommitted proposals; anything else waits as a pending change.
//!
//! Design tickets get an isolated canvas of their own: each feedback round is
//! a proposal room, each proposal one or more frames in it, and nothing there
//! reaches the app canvas until a proposal is approved through the ticket's
//! design gate.
//!
//! This is the strict write side the server applies; the native app's canvas
//! reads documents leniently and shares the frame geometry from here.

use crate::canvas_design::{self as design, child, parse_id, Issue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// A frame's footprint on the canvas: always this wide, with a name tag above
/// the screen, and at least this tall; a design taller than its width
/// stretches the frame ([`frame_size`]).
pub const FRAME_WIDTH: f64 = 240.0;
pub const FRAME_HEIGHT: f64 = 206.0;
pub const FRAME_TAG: f64 = 26.0;
/// The space left beside a frame that had to be moved off another.
pub const FRAME_GAP: f64 = 40.0;
/// Horizontal step between frames placed in a row.
pub const FRAME_STEP_X: f64 = FRAME_WIDTH + FRAME_GAP;
/// Vertical step between rows of frames: room under each for its label.
pub const FRAME_STEP_Y: f64 = 263.0;
/// Where the first room starts, and the gap left above a new room.
pub const CANVAS_ORIGIN: (f64, f64) = (60.0, 120.0);
pub const ROOM_GAP: f64 = 140.0;
/// Frames placed in one row before wrapping.
pub const ROW_LENGTH: usize = 4;

pub const MAX_TITLE: usize = 80;
pub const MAX_TEXT: usize = 400;
pub const MAX_NOTE: usize = 400;
pub const MAX_HTML: usize = 200_000;
pub const MAX_IMAGE: usize = 2_000_000;
pub const MAX_OPS: usize = 200;
/// Versions kept per canvas.
pub const HISTORY_LIMIT: usize = 80;

/// A number written as JavaScript would: whole numbers without a fraction.
mod js_number {
    use serde::Serializer;

    pub fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        if value.fract() == 0.0 && value.abs() < 9.0e15 {
            serializer.serialize_i64(*value as i64)
        } else {
            serializer.serialize_f64(*value)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CanvasFrame {
    pub id: String,
    pub room: String,
    /// The screen's name, shown on the frame's tag.
    pub name: String,
    pub heading: String,
    pub detail: String,
    /// The frame's primary action label; its link is `next`.
    pub action: String,
    pub next: Option<String>,
    #[serde(serialize_with = "js_number::serialize")]
    pub x: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub y: f64,
    pub note: String,
    /// The proposal this frame belongs to on a ticket's canvas; frames of one
    /// round that share it are one proposal. Empty or absent: a proposal by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
    pub style: String,
    pub kind: String,
    /// A full HTML page, for `kind: "html"`.
    pub html: String,
    /// An image URL or data URI, for `kind: "image"`.
    pub image: String,
    /// The screen as elements, for `kind: "design"`.
    pub design: Option<Value>,
    pub author: String,
}

impl Default for CanvasFrame {
    fn default() -> Self {
        CanvasFrame {
            id: String::new(),
            room: String::new(),
            name: String::new(),
            heading: String::new(),
            detail: String::new(),
            action: String::new(),
            next: None,
            x: 0.0,
            y: 0.0,
            note: String::new(),
            proposal: None,
            style: "project".into(),
            kind: "screen".into(),
            html: String::new(),
            image: String::new(),
            design: None,
            author: "user".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CanvasRoom {
    pub id: String,
    pub title: String,
    /// What the direction is about, in a sentence or two.
    pub brief: String,
    pub role: String,
    /// The feature a proposal is a direction for; directions for one feature are alternatives.
    pub feature: String,
    /// The app room a proposal is for. Absent: the project's first app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// For an app room: the project application it shows. Absent: the project's first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    /// The direction made current among its feature's alternatives.
    pub current: bool,
    /// The direction has been added to the app room.
    pub merged: bool,
    pub author: String,
}

impl Default for CanvasRoom {
    fn default() -> Self {
        CanvasRoom {
            id: String::new(),
            title: String::new(),
            brief: String::new(),
            role: "proposal".into(),
            feature: String::new(),
            app: None,
            application: None,
            current: false,
            merged: false,
            author: "user".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingChange {
    pub id: String,
    pub summary: String,
    /// The operations, as [`parse_ops`] cleaned them.
    pub ops: Vec<Value>,
    /// The revision the change was made against; a later one needs a refresh first.
    pub base_revision: i64,
    pub created_at: String,
    /// Who made it; older changes, without one, are the agent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
}

impl PendingChange {
    pub fn by(&self) -> &str {
        self.author.as_deref().unwrap_or("agent")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasDoc {
    pub project_id: String,
    pub revision: i64,
    pub rooms: Vec<CanvasRoom>,
    pub frames: Vec<CanvasFrame>,
    pub pending: Option<PendingChange>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasVersion {
    pub revision: i64,
    pub title: String,
    pub author: String,
    pub at: String,
    pub rooms: Vec<CanvasRoom>,
    pub frames: Vec<CanvasFrame>,
}

/// A refusal worded for whoever made the change.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasError(pub String);

impl std::fmt::Display for CanvasError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn refuse<T>(message: impl Into<String>) -> Result<T, CanvasError> {
    Err(CanvasError(message.into()))
}

pub fn empty_canvas(project_id: &str, now: &str) -> CanvasDoc {
    CanvasDoc { project_id: project_id.into(), revision: 0, rooms: Vec::new(), frames: Vec::new(), pending: None, updated_at: now.into() }
}

/// Entries of a stored list that still read; the rest are dropped.
pub fn lenient_list<T: for<'de> Deserialize<'de>>(value: Option<&Value>) -> Vec<T> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(|entry| serde_json::from_value(entry.clone()).ok()).collect()
}

/// Read a stored document leniently: what is malformed is dropped, never fatal.
pub fn read_canvas(project_id: &str, value: &Value, now: &str) -> CanvasDoc {
    let mut doc = empty_canvas(project_id, now);
    if !value.is_object() {
        return doc;
    }
    doc.revision = value.get("revision").and_then(Value::as_i64).unwrap_or(0);
    doc.rooms = lenient_list(value.get("rooms"));
    doc.frames = lenient_list(value.get("frames"));
    doc.pending = value.get("pending").and_then(|pending| serde_json::from_value(pending.clone()).ok());
    if let Some(at) = value.get("updatedAt").and_then(Value::as_str) {
        doc.updated_at = at.into();
    }
    doc
}

/// A frame's size on the canvas: [`FRAME_WIDTH`] wide, and as tall as its
/// design's page scaled to that width (with its tag), never under [`FRAME_HEIGHT`].
pub fn frame_size(kind: &str, design: Option<&Value>) -> (f64, f64) {
    let page = design.filter(|_| kind == "design");
    let tall = match page.map(|page| (page["width"].as_f64(), page["height"].as_f64())) {
        Some((Some(width), Some(height))) if width > 0.0 => FRAME_TAG + height * FRAME_WIDTH / width,
        _ => 0.0,
    };
    (FRAME_WIDTH, FRAME_HEIGHT.max(tall))
}

fn size_of(frame: &CanvasFrame) -> (f64, f64) {
    frame_size(&frame.kind, frame.design.as_ref())
}

/// How far frames may overlap and still count as side by side.
const OVERLAP_SLACK: f64 = 12.0;

fn covers(a: &CanvasFrame, b: &CanvasFrame) -> bool {
    let ((aw, ah), (bw, bh)) = (size_of(a), size_of(b));
    a.x + OVERLAP_SLACK < b.x + bw && b.x + OVERLAP_SLACK < a.x + aw && a.y + OVERLAP_SLACK < b.y + bh && b.y + OVERLAP_SLACK < a.y + ah
}

/// Keep frame `index` where it was put unless that covers another of
/// `others`; then move it right, past what it lands on, until it is clear.
fn clear_spot(frames: &mut [CanvasFrame], index: usize, others: &[usize]) {
    loop {
        let frame = &frames[index];
        let crowded: Vec<f64> = others.iter().filter(|other| **other != index && covers(frame, &frames[**other])).map(|other| frames[*other].x + size_of(&frames[*other]).0 + FRAME_GAP).collect();
        if crowded.is_empty() {
            return;
        }
        frames[index].x = crowded.into_iter().fold(f64::MIN, f64::max);
    }
}

/// The lowest edge of what is on the canvas, so a new room starts below it.
fn bottom(frames: &[CanvasFrame]) -> f64 {
    if frames.is_empty() {
        return CANVAS_ORIGIN.1 - ROOM_GAP;
    }
    frames.iter().map(|frame| frame.y + size_of(frame).1).fold(f64::MIN, f64::max)
}

/// Where the next frame of `room` goes when the operation gives no position.
pub fn next_slot(frames: &[CanvasFrame], room: &str) -> (f64, f64) {
    let members: Vec<&CanvasFrame> = frames.iter().filter(|frame| frame.room == room).collect();
    if members.is_empty() {
        return (CANVAS_ORIGIN.0, bottom(frames) + ROOM_GAP);
    }
    let top = members.iter().map(|frame| frame.y).fold(f64::MAX, f64::min);
    let left = members.iter().map(|frame| frame.x).fold(f64::MAX, f64::min);
    let index = members.len();
    (left + (index % ROW_LENGTH) as f64 * FRAME_STEP_X, top + (index / ROW_LENGTH) as f64 * FRAME_STEP_Y)
}

/// The app room a room belongs to: an app room is its own; a proposal's is the one it names, else the first.
pub fn app_room_of<'a>(rooms: &'a [CanvasRoom], room: &'a CanvasRoom) -> Option<&'a CanvasRoom> {
    if room.role == "app" {
        return Some(room);
    }
    let mut apps = rooms.iter().filter(|candidate| candidate.role == "app");
    let named = room.app.as_deref().and_then(|app| rooms.iter().find(|candidate| candidate.role == "app" && candidate.id == app));
    named.or_else(|| apps.next())
}

/// Feature directions are lettered A, B, C… in the order they were added.
pub fn room_stamp(rooms: &[CanvasRoom], room: &CanvasRoom) -> String {
    if room.role == "app" {
        return "App".into();
    }
    let index = rooms.iter().filter(|other| other.role == "proposal" && other.feature == room.feature).position(|other| other.id == room.id).map_or(-1, |index| index as i64);
    if index < 26 {
        char::from(b'A' + index.max(0) as u8).to_string()
    } else {
        (index + 1).to_string()
    }
}

fn slug(value: &str) -> String {
    let mut out = String::new();
    for c in value.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed: String = out.trim_matches('-').chars().take(24).collect();
    if trimmed.is_empty() {
        "item".into()
    } else {
        trimmed
    }
}

fn fresh_id(taken: &mut HashSet<String>, prefix: &str, hint: &str) -> String {
    let base = format!("{prefix}_{}", slug(hint));
    let mut candidate = base.clone();
    let mut n = 2;
    while taken.contains(&candidate) {
        candidate = format!("{base}_{n}");
        n += 1;
    }
    taken.insert(candidate.clone());
    candidate
}

/* Operations ----------------------------------------------------------------- */

#[derive(Clone, Copy)]
enum Check {
    Id,
    NullableId,
    Title,
    TitleRequired,
    Text,
    Note,
    Coord,
    Style,
    Kind,
    Html,
    Image,
    Design,
    Role,
    Frames,
    Index,
    Node,
    Set,
}

fn checked(check: Check, value: &Value, path: &[String]) -> Result<Value, Issue> {
    let string = |max: usize, trim: bool, min: usize| -> Result<Value, Issue> {
        let text = value.as_str().ok_or_else(|| Issue::new(path, "Expected a string"))?;
        let text = if trim { text.trim() } else { text };
        let length = text.encode_utf16().count();
        if length < min {
            return Err(Issue::new(path, "Required"));
        }
        if length > max {
            return Err(Issue::new(path, format!("Use at most {max} characters")));
        }
        Ok(Value::String(text.to_string()))
    };
    let choice = |options: &[&str]| match value.as_str() {
        Some(text) if options.contains(&text) => Ok(value.clone()),
        _ => Err(Issue::new(path, format!("Use one of {}", options.join(", ")))),
    };
    match check {
        Check::Id => parse_id(value, path).map(Value::String),
        Check::NullableId => if value.is_null() { Ok(Value::Null) } else { parse_id(value, path).map(Value::String) },
        Check::Title => string(MAX_TITLE, true, 0),
        Check::TitleRequired => string(MAX_TITLE, true, 1),
        Check::Text => string(MAX_TEXT, false, 0),
        Check::Note => string(MAX_NOTE, false, 0),
        Check::Html => string(MAX_HTML, false, 0),
        Check::Image => string(MAX_IMAGE, false, 0),
        Check::Coord => match value.as_f64() {
            Some(number) if number.is_finite() && (-100_000.0..=100_000.0).contains(&number) => Ok(value.clone()),
            _ => Err(Issue::new(path, "Use a number from -100000 to 100000")),
        },
        Check::Style => choice(&["project", "local"]),
        Check::Kind => choice(&["screen", "design", "html", "image"]),
        Check::Role => choice(&["app", "proposal"]),
        Check::Design => if value.is_null() { Ok(Value::Null) } else { design::parse_node(value, path) },
        Check::Node => design::parse_node(value, path),
        Check::Set => design::parse_changes(value, path).map(Value::Object),
        Check::Index => match value.as_u64() {
            Some(_) => Ok(value.clone()),
            None => Err(Issue::new(path, "Use a whole number from 0")),
        },
        Check::Frames => {
            let list = value.as_array().ok_or_else(|| Issue::new(path, "Expected an array"))?;
            if list.is_empty() || list.len() > 100 {
                return Err(Issue::new(path, "Name 1 to 100 frames"));
            }
            list.iter().enumerate().map(|(index, id)| parse_id(id, &child(path, &index.to_string())).map(Value::String)).collect::<Result<Vec<_>, _>>().map(Value::Array)
        }
    }
}

const FRAME_FIELDS: [(&str, Check, bool); 14] = [
    ("name", Check::Title, false),
    ("heading", Check::Title, false),
    ("detail", Check::Text, false),
    ("action", Check::Title, false),
    ("next", Check::NullableId, false),
    ("x", Check::Coord, false),
    ("y", Check::Coord, false),
    ("note", Check::Note, false),
    ("proposal", Check::NullableId, false),
    ("style", Check::Style, false),
    ("kind", Check::Kind, false),
    ("html", Check::Html, false),
    ("image", Check::Image, false),
    ("design", Check::Design, false),
];

fn op_fields(op: &str) -> Option<Vec<(&'static str, Check, bool)>> {
    use Check::*;
    Some(match op {
        "room.add" => vec![("id", Id, false), ("title", TitleRequired, true), ("brief", Text, false), ("role", Role, false), ("feature", Title, false), ("app", Id, false), ("application", Id, false)],
        "room.update" => vec![("room", Id, true), ("title", TitleRequired, false), ("brief", Text, false), ("feature", Title, false), ("app", Id, false)],
        "room.remove" | "room.current" | "room.merge" => vec![("room", Id, true)],
        "rooms.combine" => vec![("id", Id, false), ("title", TitleRequired, true), ("brief", Text, false), ("feature", Title, false), ("app", Id, false), ("frames", Frames, true)],
        "frame.add" => [("id", Id, false), ("room", Id, true)].into_iter().chain(FRAME_FIELDS).collect(),
        "frame.update" => [("frame", Id, true), ("room", Id, false)].into_iter().chain(FRAME_FIELDS).collect(),
        "frame.remove" => vec![("frame", Id, true)],
        "node.add" => vec![("frame", Id, true), ("parent", Id, true), ("index", Index, false), ("node", Node, true)],
        "node.update" => vec![("frame", Id, true), ("node", Id, true), ("set", Set, true)],
        "node.move" => vec![("frame", Id, true), ("node", Id, true), ("parent", Id, true), ("index", Index, false)],
        "node.remove" => vec![("frame", Id, true), ("node", Id, true)],
        _ => return None,
    })
}

/// One operation, checked: its known fields cleaned, any others dropped.
pub fn parse_op(value: &Value, path: &[String]) -> Result<Value, Issue> {
    let object = value.as_object().ok_or_else(|| Issue::new(path, "Expected an operation object"))?;
    let op = object.get("op").and_then(Value::as_str).unwrap_or_default();
    let fields = op_fields(op).ok_or_else(|| Issue::new(&child(path, "op"), "Use one of room.add, room.update, room.remove, room.current, room.merge, rooms.combine, frame.add, frame.update, frame.remove, node.add, node.update, node.move, node.remove"))?;
    let mut clean = Map::new();
    clean.insert("op".into(), json!(op));
    for (name, check, required) in fields {
        match object.get(name) {
            Some(value) => {
                clean.insert(name.into(), checked(check, value, &child(path, name))?);
            }
            None if required => return Err(Issue::new(&child(path, name), "Required")),
            None => {}
        }
    }
    Ok(Value::Object(clean))
}

/// `CanvasOps`: 1 to [`MAX_OPS`] operations, each checked.
pub fn parse_ops(value: &Value) -> Result<Vec<Value>, Issue> {
    let list = value.as_array().ok_or_else(|| Issue::new(&[], "Expected an array of operations"))?;
    if list.is_empty() || list.len() > MAX_OPS {
        return Err(Issue::new(&[], format!("Send 1 to {MAX_OPS} operations")));
    }
    list.iter().enumerate().map(|(index, op)| parse_op(op, &[index.to_string()])).collect()
}

fn s<'a>(op: &'a Value, key: &str) -> Option<&'a str> {
    op.get(key).and_then(Value::as_str)
}

fn trimmed_or<'a>(value: Option<&'a str>, fallback: &'a str) -> &'a str {
    value.map(str::trim).filter(|text| !text.is_empty()).unwrap_or(fallback)
}

fn design_of(frame: &CanvasFrame) -> Result<&Value, CanvasError> {
    frame.design.as_ref().ok_or_else(|| CanvasError(format!("\"{}\" is not a design frame.", frame.name)))
}

fn designed(work: Result<Value, design::DesignError>) -> Result<Value, CanvasError> {
    work.map_err(|error| CanvasError(error.0))
}

struct Batch<'a> {
    rooms: Vec<CanvasRoom>,
    frames: Vec<CanvasFrame>,
    taken: HashSet<String>,
    author: &'a str,
}

impl Batch<'_> {
    fn room_index(&self, key: &str) -> Result<usize, CanvasError> {
        self.rooms.iter().position(|room| room.id == key).ok_or_else(|| CanvasError(format!("There is no room \"{key}\" on the canvas.")))
    }

    fn frame_index(&self, key: &str) -> Result<usize, CanvasError> {
        self.frames.iter().position(|frame| frame.id == key).ok_or_else(|| CanvasError(format!("There is no frame \"{key}\" on the canvas.")))
    }

    fn app_named(&self, key: &str) -> Result<String, CanvasError> {
        self.rooms.iter().find(|room| room.id == key && room.role == "app").map(|room| room.id.clone()).ok_or_else(|| CanvasError(format!("\"{key}\" is not an app room on the canvas.")))
    }

    fn claim(&mut self, wanted: Option<&str>, prefix: &str, hint: &str) -> Result<String, CanvasError> {
        match wanted {
            None => Ok(fresh_id(&mut self.taken, prefix, hint)),
            Some(wanted) if self.taken.contains(wanted) => refuse(format!("\"{wanted}\" is already used on the canvas.")),
            Some(wanted) => {
                self.taken.insert(wanted.to_string());
                Ok(wanted.to_string())
            }
        }
    }

    /// The app room a proposal is for; the first app when it names none, created when there is none.
    fn app_room(&mut self, for_room: Option<usize>) -> Result<String, CanvasError> {
        let existing = match for_room {
            Some(index) => app_room_of(&self.rooms, &self.rooms[index]).map(|room| room.id.clone()),
            None => self.rooms.iter().find(|room| room.role == "app").map(|room| room.id.clone()),
        };
        if let Some(id) = existing {
            return Ok(id);
        }
        let id = self.claim(None, "room", "app")?;
        self.rooms.insert(0, CanvasRoom { id: id.clone(), title: "Application".into(), role: "app".into(), current: true, author: self.author.into(), ..CanvasRoom::default() });
        Ok(id)
    }

    /// Copy frames into `target` with their links between them, from `origin`; returns the copies' indexes.
    fn copy_frames(&mut self, sources: &[CanvasFrame], target: &str, origin: (f64, f64)) -> Result<(), CanvasError> {
        let left = sources.iter().map(|source| source.x).fold(f64::MAX, f64::min);
        let top = sources.iter().map(|source| source.y).fold(f64::MAX, f64::min);
        let mut ids = HashMap::new();
        for source in sources {
            let hint = if source.name.is_empty() { source.heading.clone() } else { source.name.clone() };
            ids.insert(source.id.clone(), self.claim(None, "frame", &hint)?);
        }
        for source in sources {
            self.frames.push(CanvasFrame {
                id: ids[&source.id].clone(),
                room: target.into(),
                next: source.next.as_ref().and_then(|next| ids.get(next).cloned()),
                x: origin.0 + (source.x - left),
                y: origin.1 + (source.y - top),
                author: self.author.into(),
                ..source.clone()
            });
        }
        Ok(())
    }
}

/// Apply one batch (as [`parse_ops`] cleaned it) and return the new document.
/// All or nothing: an operation naming a room or frame that does not exist
/// refuses the whole batch with a sentence saying which.
pub fn apply_ops(doc: &CanvasDoc, ops: &[Value], author: &str) -> Result<CanvasDoc, CanvasError> {
    let mut batch = Batch {
        rooms: doc.rooms.clone(),
        frames: doc.frames.clone(),
        taken: doc.rooms.iter().map(|room| room.id.clone()).chain(doc.frames.iter().map(|frame| frame.id.clone())).collect(),
        author,
    };
    // Frames this batch adds or changes, by id, checked against the app room's rule after it.
    let mut touched: Vec<String> = Vec::new();
    // Frames placed for someone (the agent's, or any given no position), cleared of the others after it.
    let mut placed: Vec<String> = Vec::new();
    for op in ops {
        match s(op, "op").unwrap_or_default() {
            "room.add" => {
                let role = s(op, "role").unwrap_or("proposal");
                let title = s(op, "title").unwrap_or_default();
                if role == "app" && op.get("app").is_some() {
                    return refuse("An app room does not belong to another app.");
                }
                if let Some(app) = s(op, "app") {
                    batch.app_named(app)?;
                }
                let feature = if role == "app" { String::new() } else { trimmed_or(s(op, "feature"), title).to_string() };
                let first = role == "proposal" && !batch.rooms.iter().any(|room| room.role == "proposal" && room.feature == feature);
                let id = batch.claim(s(op, "id"), "room", title)?;
                batch.rooms.push(CanvasRoom {
                    id,
                    title: title.into(),
                    brief: s(op, "brief").unwrap_or_default().into(),
                    role: role.into(),
                    feature,
                    app: s(op, "app").map(str::to_string),
                    application: s(op, "application").filter(|_| role == "app").map(str::to_string),
                    current: role == "app" || first,
                    merged: false,
                    author: author.into(),
                });
            }
            "room.update" => {
                let index = batch.room_index(s(op, "room").unwrap_or_default())?;
                if let Some(title) = s(op, "title") {
                    batch.rooms[index].title = title.into();
                }
                if let Some(brief) = s(op, "brief") {
                    batch.rooms[index].brief = brief.into();
                }
                if let Some(feature) = s(op, "feature").filter(|_| batch.rooms[index].role == "proposal") {
                    batch.rooms[index].feature = trimmed_or(Some(feature), &batch.rooms[index].title.clone()).to_string();
                }
                if let Some(app) = s(op, "app") {
                    if batch.rooms[index].role != "proposal" {
                        return refuse("Only a proposal belongs to an app.");
                    }
                    batch.rooms[index].app = Some(batch.app_named(app)?);
                }
            }
            "room.remove" => {
                let index = batch.room_index(s(op, "room").unwrap_or_default())?;
                let target = batch.rooms.remove(index);
                let removed: HashSet<String> = batch.frames.iter().filter(|frame| frame.room == target.id).map(|frame| frame.id.clone()).collect();
                batch.frames.retain(|frame| !removed.contains(&frame.id));
                for frame in &mut batch.frames {
                    if frame.next.as_ref().is_some_and(|next| removed.contains(next)) {
                        frame.next = None;
                    }
                }
                if target.current && target.role == "proposal" {
                    if let Some(sibling) = batch.rooms.iter_mut().find(|room| room.role == "proposal" && room.feature == target.feature) {
                        sibling.current = true;
                    }
                }
            }
            "room.current" => {
                let index = batch.room_index(s(op, "room").unwrap_or_default())?;
                if batch.rooms[index].role != "proposal" {
                    return refuse("Only a proposal can be made current.");
                }
                let (id, feature) = (batch.rooms[index].id.clone(), batch.rooms[index].feature.clone());
                for room in batch.rooms.iter_mut().filter(|room| room.role == "proposal" && room.feature == feature) {
                    room.current = room.id == id;
                }
            }
            "room.merge" => {
                let index = batch.room_index(s(op, "room").unwrap_or_default())?;
                let target = batch.rooms[index].clone();
                if target.role != "proposal" {
                    return refuse("Only a proposal can be added to the app.");
                }
                let sources: Vec<CanvasFrame> = batch.frames.iter().filter(|frame| frame.room == target.id).cloned().collect();
                if sources.is_empty() {
                    return refuse(format!("\"{}\" has no frames to add.", target.title));
                }
                let app = batch.app_room(Some(index))?;
                let app_frames: Vec<&CanvasFrame> = batch.frames.iter().filter(|frame| frame.room == app).collect();
                let origin = if app_frames.is_empty() {
                    (CANVAS_ORIGIN.0, bottom(&batch.frames) + ROOM_GAP)
                } else {
                    (app_frames.iter().map(|frame| frame.x).fold(f64::MAX, f64::min), app_frames.iter().map(|frame| frame.y).fold(f64::MIN, f64::max) + FRAME_STEP_Y)
                };
                // Make room: everything below the app room moves down by the height added.
                let top = sources.iter().map(|frame| frame.y).fold(f64::MAX, f64::min);
                let height = sources.iter().map(|frame| frame.y).fold(f64::MIN, f64::max) - top + FRAME_STEP_Y;
                for frame in batch.frames.iter_mut().filter(|frame| frame.room != app && frame.y >= origin.1 - FRAME_HEIGHT / 2.0) {
                    frame.y += height;
                }
                batch.copy_frames(&sources, &app, origin)?;
                for room in batch.rooms.iter_mut() {
                    if room.id == target.id {
                        room.merged = true;
                    }
                    if room.role == "proposal" && room.feature == target.feature {
                        room.current = room.id == target.id;
                    }
                }
            }
            "rooms.combine" => {
                let wanted: Vec<&str> = op["frames"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let sources = wanted.iter().map(|id| batch.frame_index(id).map(|index| batch.frames[index].clone())).collect::<Result<Vec<_>, _>>()?;
                let title = s(op, "title").unwrap_or_default();
                let source_room = batch.rooms.iter().find(|room| room.id == sources[0].room).cloned();
                let proposal_feature = source_room.as_ref().filter(|room| room.role == "proposal").map(|room| room.feature.clone()).filter(|feature| !feature.is_empty());
                let feature = s(op, "feature").map(str::trim).filter(|feature| !feature.is_empty()).map(str::to_string).or(proposal_feature).unwrap_or_else(|| title.to_string());
                let app = match s(op, "app") {
                    Some(app) => Some(batch.app_named(app)?),
                    None => source_room.and_then(|room| if room.role == "app" { Some(room.id) } else { room.app }),
                };
                let id = batch.claim(s(op, "id"), "room", title)?;
                batch.rooms.push(CanvasRoom { id: id.clone(), title: title.into(), brief: s(op, "brief").unwrap_or_default().into(), role: "proposal".into(), feature, app, author: author.into(), ..CanvasRoom::default() });
                let origin = (CANVAS_ORIGIN.0, bottom(&batch.frames) + ROOM_GAP);
                batch.copy_frames(&sources, &id, origin)?;
            }
            "frame.add" => {
                let room = batch.rooms[batch.room_index(s(op, "room").unwrap_or_default())?].id.clone();
                let slot = next_slot(&batch.frames, &room);
                let name = trimmed_or(s(op, "name"), trimmed_or(s(op, "heading"), "Screen")).to_string();
                let has_design = op.get("design").is_some_and(|design| !design.is_null());
                let kind = s(op, "kind").map(str::to_string).unwrap_or_else(|| {
                    if has_design {
                        "design"
                    } else if s(op, "html").is_some_and(|html| !html.is_empty()) {
                        "html"
                    } else if s(op, "image").is_some_and(|image| !image.is_empty()) {
                        "image"
                    } else {
                        "screen"
                    }
                    .into()
                });
                let design = if has_design { Some(designed(design::design_root(&op["design"]))?) } else { None };
                let id = batch.claim(s(op, "id"), "frame", &name)?;
                let (x, y) = (op.get("x").and_then(Value::as_f64), op.get("y").and_then(Value::as_f64));
                if author == "agent" || x.is_none() || y.is_none() {
                    placed.push(id.clone());
                }
                touched.push(id.clone());
                batch.frames.push(CanvasFrame {
                    id,
                    room,
                    heading: s(op, "heading").map(str::to_string).unwrap_or_else(|| name.clone()),
                    name,
                    detail: s(op, "detail").unwrap_or_default().into(),
                    action: s(op, "action").unwrap_or_default().into(),
                    // Links are resolved after the batch, so frames may link forward.
                    next: s(op, "next").map(str::to_string),
                    x: x.unwrap_or(slot.0),
                    y: y.unwrap_or(slot.1),
                    note: s(op, "note").unwrap_or_default().into(),
                    proposal: Some(s(op, "proposal").unwrap_or_default().into()),
                    style: s(op, "style").unwrap_or("project").into(),
                    kind,
                    html: s(op, "html").unwrap_or_default().into(),
                    image: s(op, "image").unwrap_or_default().into(),
                    design,
                    author: author.into(),
                });
            }
            "frame.update" => {
                let index = batch.frame_index(s(op, "frame").unwrap_or_default())?;
                if let Some(room) = s(op, "room") {
                    let room = batch.rooms[batch.room_index(room)?].id.clone();
                    batch.frames[index].room = room;
                }
                let frame = &mut batch.frames[index];
                for (key, field) in [("name", &mut frame.name), ("heading", &mut frame.heading), ("detail", &mut frame.detail), ("action", &mut frame.action), ("note", &mut frame.note), ("style", &mut frame.style), ("kind", &mut frame.kind), ("html", &mut frame.html), ("image", &mut frame.image)] {
                    if let Some(value) = s(op, key) {
                        *field = value.into();
                    }
                }
                if let Some(proposal) = op.get("proposal") {
                    frame.proposal = Some(proposal.as_str().unwrap_or_default().into());
                }
                if let Some(design) = op.get("design") {
                    frame.design = if design.is_null() { None } else { Some(designed(design::design_root(design))?) };
                }
                if let Some(x) = op.get("x").and_then(Value::as_f64) {
                    frame.x = x.round();
                }
                if let Some(y) = op.get("y").and_then(Value::as_f64) {
                    frame.y = y.round();
                }
                if let Some(next) = op.get("next") {
                    frame.next = next.as_str().map(str::to_string);
                }
                if ["kind", "html", "image", "room"].iter().any(|key| op.get(*key).is_some()) {
                    touched.push(frame.id.clone());
                }
                if author == "agent" && (op.get("x").is_some() || op.get("y").is_some()) {
                    placed.push(frame.id.clone());
                }
            }
            "frame.remove" => {
                let index = batch.frame_index(s(op, "frame").unwrap_or_default())?;
                let removed = batch.frames.remove(index);
                for frame in &mut batch.frames {
                    if frame.next.as_deref() == Some(removed.id.as_str()) {
                        frame.next = None;
                    }
                }
            }
            kind @ ("node.add" | "node.update" | "node.move" | "node.remove") => {
                let index = batch.frame_index(s(op, "frame").unwrap_or_default())?;
                let tree = design_of(&batch.frames[index])?;
                let node = s(op, "node").unwrap_or_default();
                let at = op.get("index").and_then(Value::as_u64).map(|index| index as usize);
                let changed = match kind {
                    "node.add" => design::add_node(tree, s(op, "parent").unwrap_or_default(), &op["node"], at),
                    "node.update" => design::update_node(tree, node, op["set"].as_object().unwrap_or(&Map::new())),
                    "node.move" => design::move_node(tree, node, s(op, "parent").unwrap_or_default(), at),
                    _ => design::remove_node(tree, node),
                };
                batch.frames[index].design = Some(designed(changed)?);
            }
            other => return refuse(format!("\"{other}\" is not a canvas operation.")),
        }
    }
    // The agent places frames where it likes, and the user drops them where
    // they like; only a frame placed for someone moves, and only off another.
    let mut unsettled: Vec<usize> = Vec::new();
    for id in &placed {
        if let Some(index) = batch.frames.iter().position(|frame| &frame.id == id) {
            if !unsettled.contains(&index) {
                unsettled.push(index);
            }
        }
    }
    while let Some(index) = (!unsettled.is_empty()).then(|| unsettled.remove(0)) {
        let others: Vec<usize> = (0..batch.frames.len()).filter(|other| !unsettled.contains(other)).collect();
        clear_spot(&mut batch.frames, index, &others);
    }
    if author == "agent" {
        let app_rooms: HashSet<&str> = batch.rooms.iter().filter(|room| room.role == "app").map(|room| room.id.as_str()).collect();
        for frame in batch.frames.iter().filter(|frame| touched.contains(&frame.id)) {
            if app_rooms.contains(frame.room.as_str()) && (frame.kind == "image" || frame.kind == "html") {
                return refuse(format!("The app room shows each screen rebuilt from canvas elements: build \"{}\" as a design frame (kind \"design\"), not a screenshot or an HTML page.", frame.name));
            }
        }
    }
    for frame in &batch.frames {
        match &frame.next {
            Some(next) if next == &frame.id => return refuse(format!("\"{}\" cannot link to itself.", frame.name)),
            Some(next) if !batch.frames.iter().any(|other| &other.id == next) => return refuse(format!("\"{}\" links to \"{next}\", which is not on the canvas.", frame.name)),
            _ => {}
        }
    }
    Ok(CanvasDoc { rooms: batch.rooms, frames: batch.frames, ..doc.clone() })
}

/// Whether an agent's batch only touches its own uncommitted proposals (new
/// rooms, or proposals it wrote that are not current and not in the app).
/// Those apply at once; anything else waits for the user as a pending change.
pub fn agent_applies_directly(doc: &CanvasDoc, ops: &[Value]) -> bool {
    let mut own: HashSet<String> = doc.rooms.iter().filter(|room| room.role == "proposal" && room.author == "agent" && !room.current && !room.merged).map(|room| room.id.clone()).collect();
    let mut own_frames: HashSet<String> = doc.frames.iter().filter(|frame| own.contains(&frame.room)).map(|frame| frame.id.clone()).collect();
    // Frames added to its own rooms in this batch may be linked before they are added.
    for op in ops {
        let kind = s(op, "op").unwrap_or_default();
        if let (true, Some(id)) = (kind == "room.add" || kind == "rooms.combine", s(op, "id")) {
            own.insert(id.into());
        }
        if let (true, Some(id)) = (kind == "frame.add" && s(op, "room").is_some_and(|room| own.contains(room)), s(op, "id")) {
            own_frames.insert(id.into());
        }
    }
    for op in ops {
        let frame = s(op, "frame").unwrap_or_default();
        let next_ok = |frames: &HashSet<String>| s(op, "next").is_none_or(|next| frames.contains(next));
        match s(op, "op").unwrap_or_default() {
            "room.add" => {
                if s(op, "role") == Some("app") {
                    return false;
                }
                // A frame cannot be placed in it without its id; keep it reviewable.
                match s(op, "id") {
                    Some(id) => {
                        own.insert(id.into());
                    }
                    None => return false,
                }
            }
            "rooms.combine" => match s(op, "id") {
                Some(id) => {
                    own.insert(id.into());
                }
                None => return false,
            },
            "room.update" | "room.remove" => {
                if !own.contains(s(op, "room").unwrap_or_default()) {
                    return false;
                }
            }
            "frame.add" => {
                if !own.contains(s(op, "room").unwrap_or_default()) {
                    return false;
                }
                if let Some(id) = s(op, "id") {
                    own_frames.insert(id.into());
                }
                if !next_ok(&own_frames) {
                    return false;
                }
            }
            "frame.update" => {
                if !own_frames.contains(frame) || s(op, "room").is_some_and(|room| !own.contains(room)) || !next_ok(&own_frames) {
                    return false;
                }
            }
            "frame.remove" | "node.add" | "node.update" | "node.move" | "node.remove" => {
                if !own_frames.contains(frame) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// One line per operation, for a pending change's summary and a version's title.
pub fn describe_ops(doc: &CanvasDoc, ops: &[Value]) -> String {
    let name = |id: &str| doc.frames.iter().find(|frame| frame.id == id).map_or(id.to_string(), |frame| frame.name.clone());
    let room_name = |id: &str| doc.rooms.iter().find(|room| room.id == id).map_or(id.to_string(), |room| room.title.clone());
    let mut lines: Vec<String> = Vec::new();
    for op in ops {
        let frame = s(op, "frame").unwrap_or_default();
        let room = s(op, "room").unwrap_or_default();
        let node = s(op, "node").unwrap_or_default();
        let line = match s(op, "op").unwrap_or_default() {
            "room.add" => format!("Added {}", if s(op, "role") == Some("app") { "the app room".to_string() } else { format!("direction \"{}\"", s(op, "title").unwrap_or_default()) }),
            "room.update" => format!("Edited \"{}\"", room_name(room)),
            "room.remove" => format!("Removed \"{}\"", room_name(room)),
            "room.current" => format!("Made \"{}\" current", room_name(room)),
            "room.merge" => format!("Added \"{}\" to the app", room_name(room)),
            "rooms.combine" => {
                let count = op["frames"].as_array().map_or(0, Vec::len);
                format!("Combined {count} frame{} into \"{}\"", if count == 1 { "" } else { "s" }, s(op, "title").unwrap_or_default())
            }
            "frame.add" => format!("Added {}", [s(op, "name"), s(op, "heading")].into_iter().flatten().find(|text| !text.is_empty()).unwrap_or("a frame")),
            "frame.update" => format!("Edited {}", name(frame)),
            "frame.remove" => format!("Removed {}", name(frame)),
            "node.add" => {
                let added = &op["node"];
                let label = [s(added, "name"), s(added, "role"), s(added, "type")].into_iter().flatten().find(|text| !text.is_empty()).unwrap_or_default();
                format!("Added {label} to {}", name(frame))
            }
            "node.update" => format!("Edited {node} on {}", name(frame)),
            "node.move" => format!("Moved {node} on {}", name(frame)),
            _ => format!("Removed {node} from {}", name(frame)),
        };
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if lines.len() <= 3 {
        lines.join(" · ")
    } else {
        format!("{} and {} more changes", lines[..2].join(" · "), lines.len() - 2)
    }
}

pub fn version_of(doc: &CanvasDoc, title: &str, author: &str, at: &str) -> CanvasVersion {
    CanvasVersion { revision: doc.revision, title: title.into(), author: author.into(), at: at.into(), rooms: doc.rooms.clone(), frames: doc.frames.clone() }
}

/* Design tickets ---------------------------------------------------------------- */

/// Separates the project from the design ticket in an isolated canvas's storage key.
pub const TICKET_SEPARATOR: &str = ":";

/// The storage key of a design ticket's isolated canvas.
pub fn ticket_canvas_key(project_id: &str, ticket_id: &str) -> String {
    format!("{project_id}{TICKET_SEPARATOR}{ticket_id}")
}

/// The project a canvas key belongs to: the key itself, or the part before a ticket's separator.
pub fn canvas_project(key: &str) -> &str {
    key.split(TICKET_SEPARATOR).next().unwrap_or(key)
}

/// What is kept beside a ticket's isolated canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketLink {
    /// The app-room frame (view) the ticket was picked up for, if any.
    pub view: Option<String>,
    /// The proposal the user chose, not yet approved.
    pub chosen: Option<String>,
    /// The proposal approved and handed to engineering; the choice is closed after it.
    pub approved: Option<String>,
    pub picked_at: String,
}

/// Read a stored link leniently.
pub fn read_link(value: &Value) -> Option<TicketLink> {
    if !value.is_object() {
        return None;
    }
    let text = |key: &str| value.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
    Some(TicketLink { view: text("view"), chosen: text("chosen"), approved: text("approved"), picked_at: value.get("pickedAt").and_then(Value::as_str).unwrap_or_default().into() })
}

/// A proposal: one direction that may span several screens and flow states.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    /// What a choice names: the frames' shared `proposal` id, or a single frame's own id.
    pub key: String,
    pub frames: Vec<CanvasFrame>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Round {
    pub room: CanvasRoom,
    pub number: usize,
    pub frames: Vec<CanvasFrame>,
    pub proposals: Vec<Proposal>,
}

pub fn proposal_key(frame: &CanvasFrame) -> &str {
    frame.proposal.as_deref().filter(|proposal| !proposal.is_empty()).unwrap_or(&frame.id)
}

/// Group a round's frames into proposals, in the order their first frame appears.
pub fn proposals_of(frames: &[CanvasFrame]) -> Vec<Proposal> {
    let mut units: Vec<Proposal> = Vec::new();
    for frame in frames {
        let key = proposal_key(frame);
        match units.iter_mut().find(|unit| unit.key == key) {
            Some(unit) => unit.frames.push(frame.clone()),
            None => units.push(Proposal { key: key.into(), frames: vec![frame.clone()] }),
        }
    }
    units
}

/// The rounds of an isolated canvas in the order they were added.
pub fn rounds_of(rooms: &[CanvasRoom], frames: &[CanvasFrame]) -> Vec<Round> {
    rooms
        .iter()
        .filter(|room| room.role == "proposal")
        .enumerate()
        .map(|(index, room)| {
            let members: Vec<CanvasFrame> = frames.iter().filter(|frame| frame.room == room.id).cloned().collect();
            Round { room: room.clone(), number: index + 1, proposals: proposals_of(&members), frames: members }
        })
        .collect()
}

/// Refuse what an isolated canvas never holds: the app room, or a merge into one.
pub fn refuse_on_isolated(ops: &[Value]) -> Result<(), CanvasError> {
    for op in ops {
        if s(op, "op") == Some("room.add") && s(op, "role") == Some("app") {
            return refuse("A design ticket's isolated canvas has no app room: add proposals in round rooms.");
        }
        if s(op, "op") == Some("room.merge") {
            return refuse("A proposal reaches the application canvas only once it is approved through the ticket's design gate.");
        }
    }
    Ok(())
}

fn normal(value: &str) -> String {
    let mut out = String::new();
    for c in value.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

/// The app screens a ticket affects: the view it was picked up for while it
/// is still in the app room, then every app frame its design context names.
pub fn ticket_views(app_frames: &[CanvasFrame], link: Option<&TicketLink>, hints: &[String]) -> Vec<CanvasFrame> {
    let said: Vec<String> = hints.iter().map(|hint| normal(hint)).filter(|hint| !hint.is_empty()).collect();
    let named: Vec<&CanvasFrame> = app_frames
        .iter()
        .filter(|frame| {
            let name = normal(&frame.name);
            !name.is_empty() && said.iter().any(|hint| *hint == name || format!(" {hint} ").contains(&format!(" {name} ")))
        })
        .collect();
    let linked = link.and_then(|link| link.view.as_deref()).and_then(|view| app_frames.iter().find(|frame| frame.id == view));
    match linked {
        Some(linked) => std::iter::once(linked.clone()).chain(named.into_iter().filter(|frame| frame.id != linked.id).cloned()).collect(),
        None => named.into_iter().cloned().collect(),
    }
}

/// The frames of a canvas's app rooms: the product as it is.
pub fn app_frames(rooms: &[CanvasRoom], frames: &[CanvasFrame]) -> Vec<CanvasFrame> {
    let app: HashSet<&str> = rooms.iter().filter(|room| room.role == "app").map(|room| room.id.as_str()).collect();
    frames.iter().filter(|frame| app.contains(frame.room.as_str())).cloned().collect()
}

/// What a ticket's design context names: its route, screens and components, its title and its feature's.
pub fn ticket_hints(context: &Value, title: &str, feature: Option<&str>) -> Vec<String> {
    let raw = match context {
        Value::String(text) => serde_json::from_str(if text.is_empty() { "{}" } else { text }).unwrap_or(Value::Null),
        other => other.clone(),
    };
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".into(),
        other => other.to_string(),
    };
    let list = |key: &str| raw.get(key).and_then(Value::as_array).map(|items| items.iter().map(text).collect::<Vec<_>>()).unwrap_or_default();
    let route = raw.get("route").filter(|route| !route.is_null()).map(text).unwrap_or_default();
    std::iter::once(route).chain(list("screens")).chain(list("components")).chain([title.to_string(), feature.unwrap_or_default().to_string()]).filter(|hint| !hint.is_empty()).collect()
}

/// Refused once a ticket's proposal is approved: its canvas is closed to choices and resets.
pub const APPROVED_CLOSED: &str = "A proposal on this ticket is already approved and handed to engineering.";

/// Why an approved proposal would have nowhere to go, or none when it reaches
/// engineering. `reaches` says whether `design.approved` from a node gets to
/// an engineering node. The sentence says what to change.
pub fn handoff_blocked(nodes: &[(String, String, String)], plugin: &str, reaches: impl Fn(&str) -> bool) -> Option<String> {
    let canvas: Vec<&(String, String, String)> = nodes.iter().filter(|(_, node_plugin, _)| node_plugin == plugin).collect();
    let Some((_, _, title)) = canvas.first() else {
        return Some("This project's workflow has no Canvas node, so an approved proposal has nowhere to go. Add the Canvas node in Workflow, connect its Approved designs output to Engineering, then approve again.".into());
    };
    if canvas.iter().any(|(id, _, _)| reaches(id)) {
        return None;
    }
    Some(format!(
        "The {title} node in this project's workflow is not connected to Engineering, so an approved proposal has nowhere to go. In Workflow, connect {title}'s Approved designs (design.approved) to Engineering, then approve again."
    ))
}

const SPEC_IMAGE_MAX: usize = 1_500_000;

/// The spec an approved proposal becomes: the design ticket's pinned
/// artifact, which engineering builds from. A single HTML proposal is its
/// page; any other is written out, with its elements when it has them.
pub fn proposal_spec(frames: &[CanvasFrame], ticket_title: &str, label: &str) -> Value {
    let first = &frames[0];
    let title = crate::js::truncate(&format!("{ticket_title} · {label} {}", first.name), 500);
    let said = |frame: &CanvasFrame| -> Vec<(&'static str, String)> {
        [("Heading", &frame.heading), ("Detail", &frame.detail), ("Primary action", &frame.action), ("Note", &frame.note)].into_iter().filter(|(_, text)| !text.trim().is_empty()).map(|(target, text)| (target, text.clone())).collect()
    };
    let meta = json!({ "source": "canvas", "frame": first.id, "frames": frames.iter().map(|frame| frame.id.clone()).collect::<Vec<_>>(), "proposal": label });
    if frames.len() == 1 && first.kind == "html" && !first.html.trim().is_empty() {
        let annotations: Vec<Value> = said(first).into_iter().enumerate().map(|(index, (target, note))| json!({ "id": format!("a{}", index + 1), "target": target, "note": note })).collect();
        return json!({ "kind": "spec", "format": "html", "title": title, "body": first.html, "annotations": annotations, "meta": meta });
    }
    let mut lines: Vec<String> = vec![format!("# {}", first.name), String::new()];
    if frames.len() == 1 {
        lines.push(format!("Approved proposal {label} from the design ticket's canvas."));
    } else {
        lines.push(format!("Approved proposal {label} from the design ticket's canvas: {} screens that belong together.", frames.len()));
    }
    lines.push(String::new());
    for frame in frames {
        if frames.len() > 1 {
            lines.extend([format!("## Screen: {}", frame.name), String::new()]);
        }
        for (target, note) in said(frame) {
            lines.push(format!("- **{target}:** {note}"));
        }
        if let Some(next) = frame.next.as_ref().and_then(|next| frames.iter().find(|other| &other.id == next)) {
            lines.push(format!("- **Leads to:** {}", next.name));
        }
        if frame.kind == "html" && !frame.html.trim().is_empty() && frames.len() > 1 {
            lines.extend([String::new(), "```html".into(), frame.html.clone(), "```".into()]);
        }
        if frame.kind == "image" && !frame.image.is_empty() && frame.image.encode_utf16().count() <= SPEC_IMAGE_MAX {
            lines.extend([String::new(), format!("![{}]({})", frame.name, frame.image)]);
        }
        if let Some(design) = &frame.design {
            let heading = if frames.len() > 1 { "### Screen elements" } else { "## Screen elements" };
            lines.extend([String::new(), heading.into(), String::new(), "```json".into(), crate::js::stringify_pretty(design), "```".into()]);
        }
        lines.push(String::new());
    }
    json!({ "kind": "spec", "format": "markdown", "title": title, "body": lines.join("\n").trim(), "meta": meta })
}

#[cfg(test)]
mod tests;
