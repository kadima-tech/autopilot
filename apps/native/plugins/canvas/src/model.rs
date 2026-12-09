//! The design canvas as the app reads it, and the rules the view draws by:
//! where a room's outline goes, how a link between two frames is routed,
//! what a play-through follows, and the operation payloads every edit sends.
//! No GPUI here, so all of it is tested.
//!
//! The document and its operations are the plugin's contract with its server
//! half (`autopilot_contracts::canvas`); this is the lenient read side of it.

use crate::design::Size;
use autopilot_shared::de;
use autopilot_shared::harness::RequestFields;
use autopilot_shared::viewport::{Rect, ZoomRange};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// A frame's footprint on the canvas: its free-text title (`TAG_H`) over a
/// 4:3 screen. The server places frames with the same geometry, so it can
/// keep the frames it places from landing on each other.
pub use autopilot_shared::canvas::{FRAME_HEIGHT as FRAME_H, FRAME_TAG as TAG_H, FRAME_WIDTH as FRAME_W};
/// The screen a frame stands for is drawn at this logical size, so an HTML
/// page written for the app's 1280×960 window can be fitted into the frame.
pub const SCREEN_W: f64 = autopilot_shared::canvas_design::DESIGN_WIDTH;
/// Room outlines sit this far outside their frames, with room for the legend on top.
pub const ROOM_PAD: f64 = 22.;
pub const ROOM_LEGEND: f64 = 52.;
pub const ZOOM: ZoomRange = ZoomRange {
    min: 0.12,
    max: 6.0,
};
/// Zoom steps for the HUD and the keyboard.
pub const ZOOM_IN: f64 = 1.22;
pub const ZOOM_OUT: f64 = 0.82;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Room {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub brief: String,
    /// `app` or `proposal`.
    #[serde(deserialize_with = "de::string")]
    pub role: String,
    #[serde(deserialize_with = "de::string")]
    pub feature: String,
    #[serde(deserialize_with = "de::flag")]
    pub current: bool,
    #[serde(deserialize_with = "de::flag")]
    pub merged: bool,
    #[serde(deserialize_with = "de::string")]
    pub author: String,
    /// "App", or the direction's letter among its feature's.
    #[serde(deserialize_with = "de::string")]
    pub stamp: String,
    /// A proposal: the app room it is for; empty is the first app room.
    #[serde(default, deserialize_with = "de::string")]
    pub app: String,
    /// An app room: the project application it shows; empty is the project's first.
    #[serde(default, deserialize_with = "de::string")]
    pub application: String,
}

impl Frame {
    /// What a choice names: the shared proposal id, else the frame's own id.
    pub fn proposal_key(&self) -> &str {
        if self.proposal.is_empty() {
            &self.id
        } else {
            &self.proposal
        }
    }
}

impl Room {
    pub fn is_app(&self) -> bool {
        self.role == "app"
    }

    /// The legend's state after the title.
    pub fn state(&self) -> &'static str {
        if self.is_app() {
            "• The app as it is"
        } else if self.merged {
            "• Added to the app"
        } else if self.current {
            "• Current"
        } else {
            "• Alternative"
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Frame {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub room: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub heading: String,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::string")]
    pub action: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub next: Option<String>,
    #[serde(deserialize_with = "de::float")]
    pub x: f64,
    #[serde(deserialize_with = "de::float")]
    pub y: f64,
    #[serde(deserialize_with = "de::string")]
    pub note: String,
    /// The proposal this frame belongs to on an isolated canvas; empty when
    /// the frame is a proposal by itself.
    #[serde(deserialize_with = "de::string")]
    pub proposal: String,
    /// `project` or `local`.
    #[serde(deserialize_with = "de::string")]
    pub style: String,
    /// `screen`, `design`, `html` or `image`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub html: String,
    #[serde(deserialize_with = "de::string")]
    pub image: String,
    /// The screen as elements, for a design frame.
    #[serde(deserialize_with = "crate::design::read_design")]
    pub design: Option<crate::design::Design>,
    #[serde(deserialize_with = "de::string")]
    pub author: String,
}

impl Frame {
    pub fn next(&self) -> Option<&str> {
        self.next.as_deref().filter(|id| !id.is_empty())
    }

    pub fn is_local(&self) -> bool {
        self.style == "local"
    }

    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.x + FRAME_W, self.y + self.height())
    }

    /// How tall the frame is on the canvas, from the design's own size.
    pub fn height(&self) -> f64 {
        let fixed = |size: Size| match size {
            Size::Fixed(n) => Some(n),
            _ => None,
        };
        let page = self
            .design
            .as_ref()
            .and_then(|design| Some((fixed(design.root.width)?, fixed(design.root.height)?)));
        self.height_for(page)
    }

    /// The frame's height for a page of `page` (width, height) points: the
    /// frame is always [`FRAME_W`] wide and stretches so a long page shows in
    /// full, never shorter than the standard frame.
    pub fn height_for(&self, page: Option<(f64, f64)>) -> f64 {
        match page {
            Some((w, h)) if self.kind == "design" && w > 0. => {
                (TAG_H + h * FRAME_W / w).max(FRAME_H)
            }
            _ => FRAME_H,
        }
    }

    /// What the field `layer` currently says.
    pub fn text(&self, layer: Layer) -> &str {
        match layer {
            Layer::Heading => &self.heading,
            Layer::Action => &self.action,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pending {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub summary: String,
    pub base_revision: u64,
    /// `user` for a draft of direct edits; the agent's otherwise.
    #[serde(deserialize_with = "de::string")]
    pub author: String,
}

impl Pending {
    /// The user's own direct edits, kept apart until committed or discarded.
    pub fn is_draft(&self) -> bool {
        self.author == "user"
    }
}

/// The rooms and frames of the canvas, a pending change's preview or an old version.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Canvas {
    pub revision: u64,
    pub rooms: Vec<Room>,
    pub frames: Vec<Frame>,
    pub pending: Option<Pending>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VersionSummary {
    pub revision: u64,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub author: String,
    #[serde(deserialize_with = "de::string")]
    pub at: String,
}

impl VersionSummary {
    /// "4 · Agent · Added directions"
    pub fn label(&self) -> String {
        let who = if self.author == "agent" {
            "Agent"
        } else {
            "You"
        };
        format!("{} · {who} · {}", self.revision, self.title)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Links {
    /// The canvas agent's conversation, once opened.
    pub conversation_id: Option<String>,
}

/// `GET /api/canvas/:projectId`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CanvasPage {
    pub canvas: Canvas,
    pub preview: Option<Canvas>,
    pub history: Vec<VersionSummary>,
    pub links: Links,
    /// The design system design frames are drawn with and checked against.
    pub tokens: crate::design::Tokens,
    /// The project's open design tickets, to pick up and to highlight on their views.
    pub tickets: Vec<crate::tickets::Ticket>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct VersionPage {
    pub version: Canvas,
}

impl Canvas {
    pub fn frame(&self, id: &str) -> Option<&Frame> {
        self.frames.iter().find(|frame| frame.id == id)
    }

    pub fn room(&self, id: &str) -> Option<&Room> {
        self.rooms.iter().find(|room| room.id == id)
    }

    pub fn members<'a>(&'a self, room: &str) -> impl Iterator<Item = &'a Frame> + 'a {
        let room = room.to_owned();
        self.frames.iter().filter(move |frame| frame.room == room)
    }

    /// Whether `room` belongs to the project application `selected`, among
    /// the project's `applications` (ids, in order). A room with no
    /// application is the first one's, so single-app canvases show whole.
    pub fn room_in_application(&self, room: &str, selected: &str, applications: &[String]) -> bool {
        let Some(room) = self.room(room) else {
            return false;
        };
        let app_room = if room.is_app() {
            Some(room)
        } else {
            self.rooms
                .iter()
                .find(|other| other.is_app() && other.id == room.app)
                .or_else(|| self.app_room())
        };
        let application = app_room
            .map(|app| app.application.as_str())
            .filter(|id| !id.is_empty())
            .or_else(|| applications.first().map(String::as_str))
            .unwrap_or_default();
        application == selected
    }

    pub fn app_room(&self) -> Option<&Room> {
        self.rooms.iter().find(|room| room.is_app())
    }

    /// A room's outline: around its frames, with the legend's band on top.
    pub fn room_rect(&self, room: &str) -> Option<Rect> {
        let frames = Rect::bounding(self.members(room).map(Frame::rect))?;
        Some(Rect::new(
            frames.min_x - ROOM_PAD,
            frames.min_y - ROOM_LEGEND,
            frames.max_x + ROOM_PAD,
            frames.max_y + ROOM_PAD,
        ))
    }

    /// Everything on the canvas, outlines included.
    pub fn bounds(&self) -> Option<Rect> {
        Rect::bounding(
            self.rooms
                .iter()
                .filter_map(|room| self.room_rect(&room.id)),
        )
    }

    /// Where a room's flow starts: the frame nothing else in the room links
    /// to, else its top-left frame.
    pub fn entry(&self, room: &str) -> Option<&Frame> {
        let members: Vec<&Frame> = self.members(room).collect();
        fn top_left(a: &&&Frame, b: &&&Frame) -> std::cmp::Ordering {
            (a.y, a.x)
                .partial_cmp(&(b.y, b.x))
                .unwrap_or(std::cmp::Ordering::Equal)
        }
        let unlinked = members
            .iter()
            .filter(|frame| {
                !members
                    .iter()
                    .any(|other| other.id != frame.id && other.next() == Some(frame.id.as_str()))
            })
            .min_by(top_left);
        unlinked
            .or_else(|| members.iter().min_by(top_left))
            .copied()
    }

    /// Frames an action in `frame` may link to: the others in its room.
    pub fn destinations(&self, frame: &Frame) -> Vec<&Frame> {
        self.members(&frame.room)
            .filter(|other| other.id != frame.id)
            .collect()
    }

    /// One line per frame, for comparing two versions as text.
    pub fn rows(&self) -> String {
        let mut lines = Vec::new();
        for room in &self.rooms {
            lines.push(format!("{} · {} {}", room.stamp, room.title, room.state()));
            for frame in self.members(&room.id) {
                let to = frame
                    .next()
                    .and_then(|id| self.frame(id))
                    .map_or("Unlinked", |next| next.name.as_str());
                let mut line = format!(
                    "  {} · {} → {} · {} · {}, {}",
                    frame.name,
                    frame.heading,
                    to,
                    if frame.action.is_empty() {
                        "No action"
                    } else {
                        &frame.action
                    },
                    frame.x.round(),
                    frame.y.round()
                );
                if frame.kind != "screen" && !frame.kind.is_empty() {
                    line.push_str(&format!(" · {}", frame.kind));
                }
                if frame.is_local() {
                    line.push_str(" · local style");
                }
                if !frame.note.is_empty() {
                    line.push_str(&format!(" · Note: {}", frame.note));
                }
                lines.push(line);
            }
        }
        if lines.is_empty() {
            "Empty canvas".to_owned()
        } else {
            lines.join("\n")
        }
    }
}

/// Which text of a frame the inspector edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layer {
    #[default]
    Heading,
    Action,
}

impl Layer {
    pub fn key(self) -> &'static str {
        match self {
            Layer::Heading => "heading",
            Layer::Action => "action",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Layer::Heading => "Heading",
            Layer::Action => "Action",
        }
    }
}

/// The two tabs over the same frames and links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Representation {
    #[default]
    Design,
    Wireframe,
}

/// The view's two tabs: the design agent's conversation, and the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanvasTab {
    Agent,
    /// Anything else a window saved (older inspector tabs) opens the canvas.
    #[default]
    #[serde(other)]
    Canvas,
}

impl CanvasTab {
    pub const ALL: [CanvasTab; 2] = [Self::Agent, Self::Canvas];

    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Canvas => "Canvas",
        }
    }
}

/// The inspector's tabs beside the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InspectorTab {
    #[default]
    Inspect,
    Patterns,
}

impl InspectorTab {
    pub const ALL: [InspectorTab; 2] = [Self::Inspect, Self::Patterns];

    pub fn label(self) -> &'static str {
        match self {
            Self::Inspect => "Inspect",
            Self::Patterns => "Patterns",
        }
    }
}

/// One piece of a link's path, in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    Line((f64, f64)),
    Cubic {
        ctrl_a: (f64, f64),
        ctrl_b: (f64, f64),
        to: (f64, f64),
    },
}

/// How a link from one frame's action to another frame is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Connector {
    pub start: (f64, f64),
    pub segments: Vec<Segment>,
    /// A link back to the room's entry is dashed, under the frames.
    pub restart: bool,
    pub label_at: (f64, f64),
}

#[cfg(test)]
impl Connector {
    pub fn end(&self) -> (f64, f64) {
        match self.segments.last() {
            Some(Segment::Line(to)) | Some(Segment::Cubic { to, .. }) => *to,
            None => self.start,
        }
    }
}

/// Route a link: from the action's side to the target's side as a curve, a
/// straight drop to a frame right below, or under both frames back to the
/// room's entry.
pub fn connector(from: &Frame, to: &Frame, restart: bool) -> Connector {
    let (fx, fy, tx, ty) = (from.x, from.y, to.x, to.y);
    let centre = FRAME_W / 2.;
    let (from_h, to_h) = (from.height(), to.height());
    // A frame straight above or below: a straight line between the facing
    // edges, dashed when it returns to the entry.
    let vertical = (ty - fy).abs() > if ty > fy { from_h } else { to_h } && (tx - fx).abs() < 60.;
    if vertical {
        let (start, end) = if ty > fy {
            ((fx + centre, fy + from_h), (tx + centre, ty + 4.))
        } else {
            ((fx + centre, fy), (tx + centre, ty + to_h))
        };
        return Connector {
            start,
            segments: vec![Segment::Line(end)],
            restart,
            label_at: (start.0, (start.1 + end.1) / 2.),
        };
    }
    if restart {
        let start = (fx + centre, fy + from_h);
        let end = (tx + centre, ty + to_h);
        let floor = start.1.max(end.1) + 19.;
        return Connector {
            start,
            segments: vec![
                Segment::Line((start.0, floor)),
                Segment::Line((end.0, floor)),
                Segment::Line(end),
            ],
            restart,
            label_at: ((start.0 + end.0) / 2., floor - 4.),
        };
    }
    let action_y = FRAME_H.min(from_h) - 23.;
    let target_y = TAG_H + (FRAME_H.min(to_h) - TAG_H) / 2.;
    let backwards = tx < fx - 100.;
    let start = if backwards {
        (fx, fy + action_y)
    } else {
        (fx + FRAME_W, fy + action_y)
    };
    let end = if backwards {
        (tx + FRAME_W, ty + target_y)
    } else {
        (tx, ty + target_y)
    };
    let direction = if backwards { -1. } else { 1. };
    let bend = (end.0 - start.0).abs().mul_add(0.46, 0.).max(24.);
    Connector {
        start,
        segments: vec![Segment::Cubic {
            ctrl_a: (start.0 + bend * direction, start.1),
            ctrl_b: (end.0 - bend * direction, end.1),
            to: end,
        }],
        restart,
        label_at: ((start.0 + end.0) / 2., (start.1 + end.1) / 2. - 8.),
    }
}

/// Every link on the canvas, with the action label it carries.
pub fn connectors(
    canvas: &Canvas,
    shown: impl Fn(&Frame) -> bool,
) -> Vec<(Connector, String, bool)> {
    canvas
        .frames
        .iter()
        .filter(|frame| shown(frame))
        .filter_map(|frame| {
            let target = canvas.frame(frame.next()?)?;
            let restart = canvas.entry(&target.room).map(|entry| entry.id.as_str())
                == Some(target.id.as_str())
                && frame.id != target.id
                && target.x <= frame.x;
            let alternative = canvas
                .room(&frame.room)
                .is_some_and(|room| !room.is_app() && room.stamp != "A");
            Some((
                connector(frame, target, restart),
                frame.action.clone(),
                alternative,
            ))
        })
        .collect()
}

/// Where a play-through goes when the frame's action is followed.
pub fn advance<'a>(canvas: &'a Canvas, frame: &str) -> Option<&'a Frame> {
    canvas.frame(canvas.frame(frame)?.next()?)
}

/* Operation payloads: the one way every edit is worded. -------------------- */

pub fn set_text(frame: &str, layer: Layer, text: &str) -> Value {
    json!({ "op": "frame.update", "frame": frame, layer.key(): text })
}

pub fn set_note(frame: &str, note: &str) -> Value {
    json!({ "op": "frame.update", "frame": frame, "note": note })
}

pub fn set_style(frame: &str, local: bool) -> Value {
    json!({ "op": "frame.update", "frame": frame, "style": if local { "local" } else { "project" } })
}

pub fn move_to(frame: &str, x: f64, y: f64) -> Value {
    json!({ "op": "frame.update", "frame": frame, "x": x.round(), "y": y.round() })
}

pub fn link(frame: &str, to: Option<&str>) -> Value {
    json!({ "op": "frame.update", "frame": frame, "next": to })
}

/// A new frame in `room`, a design built from elements; the server places
/// it after the room's last.
pub fn add_frame(room: &str) -> Value {
    json!({
        "op": "frame.add", "room": room, "name": "New screen", "heading": "New screen", "action": "Continue",
        "kind": "design", "design": crate::design::starter("New screen", "Continue")
    })
}

/// The first room of an empty canvas, to draw in before any agent has.
pub fn add_room(title: &str) -> Value {
    json!({ "op": "room.add", "title": title, "feature": title })
}

pub fn remove_room(room: &str) -> Value {
    json!({ "op": "room.remove", "room": room })
}

pub fn remove_frame(frame: &str) -> Value {
    json!({ "op": "frame.remove", "frame": frame })
}

pub fn make_current(room: &str) -> Value {
    json!({ "op": "room.current", "room": room })
}

pub fn merge(room: &str) -> Value {
    json!({ "op": "room.merge", "room": room })
}

pub fn combine(frames: &[String], title: &str) -> Value {
    json!({ "op": "rooms.combine", "title": title, "frames": frames })
}

/// `POST /api/canvas/:projectId/ops`; a `draft` is kept as the user's draft
/// proposal instead of becoming a version.
pub fn ops_body(ops: Vec<Value>, title: Option<&str>, draft: bool) -> Value {
    let mut body = json!({ "ops": ops });
    if let Some(title) = title {
        body["title"] = json!(title);
    }
    if draft {
        body["draft"] = json!(true);
    }
    body
}

/// Whether a batch edits the elements of a design frame, which the user
/// collects in a draft rather than committing one edit at a time.
pub fn edits_elements(ops: &[Value]) -> bool {
    ops.iter().any(|op| {
        op["op"]
            .as_str()
            .is_some_and(|name| name.starts_with("node."))
    })
}

/// The title of the task a committed draft creates.
pub fn draft_task_title(summary: &str) -> String {
    let title: String = format!("Update designed screens: {summary}")
        .chars()
        .take(120)
        .collect();
    title
}

/// `task.create` for a committed draft: the edits, so the workstream builds
/// what the user changed on the canvas, on the harness and model the
/// composer has selected. It is opened as a board ticket and started through
/// the project's workflow.
pub fn draft_task(project_id: &str, summary: &str, harness: RequestFields) -> Value {
    let mut task = json!({
        "projectId": project_id,
        "title": draft_task_title(summary),
        "objective": format!(
            "The designed screens on the project's canvas were edited directly and the draft was committed.\n\nChanges: {summary}.\n\nRead the canvas for the committed screens and bring the app in line with them."
        ),
        "risk": "low",
    });
    if let Some(payload) = task.as_object_mut() {
        harness.insert_into(payload);
        autopilot_shared::projects::new_task::as_board_ticket(payload);
    }
    task
}

/* Wording ------------------------------------------------------------------ */

pub const EMPTY_TITLE: &str = "Start the canvas";
pub const EMPTY_BODY: &str = "Map the app as it is today, or ask the design agent for directions on a new feature. You and the agent edit the same canvas.";
pub const DISCOVER: &str = "Map the current app";
pub const DISCOVER_HINT: &str =
    "The design agent rebuilds the app's screens from canvas elements and links its flows in the app room.";
/// What "Map the current app" asks the design agent.
pub const DISCOVER_REQUEST: &str = "Map the app as it is today into the app room: render each screen you can reach as a reference, rebuild it as a design frame from canvas elements (no screenshots), link the frames in the order a user moves between them, and list what the elements could not express.";
/// The temporary control that throws the app room away and maps the app again.
pub const REDO_DISCOVERY: &str = "↻ Redo discovery";
pub const REDO_DISCOVERY_HINT: &str = "Temporary: removes the app room and has the design agent map the app again from scratch. Proposal rooms are kept.";
/// What "Redo discovery" asks the design agent once the app room is gone:
/// the discovery request, starting over.
pub fn redo_discovery_request() -> String {
    format!("The app room was removed so you can map the app again from scratch; do not reuse earlier frames. {DISCOVER_REQUEST}")
}
/// The history title of the batch that clears the app room for a redo.
pub const REDO_DISCOVERY_TITLE: &str = "Cleared the app room to redo discovery";
pub const NO_PROJECT: &str = "Choose a project to open its canvas.";
pub const SELECT_HINT: &str = "Select a frame or add one to start.";
pub const ELEMENT_HINT: &str = "Click an element on the canvas or in the layers to edit it.";
pub const STALE: &str = "The canvas changed. Refresh the proposal before applying.";
pub const DRAFT_HINT: &str = "Commit creates a task for a workstream; Discard drops these edits.";
pub const NO_LINK: &str = "This action has no linked screen.";
pub const COMBINE_HINT: &str =
    "Shift-click frames in any rooms to combine them into a new direction.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_tabs_read_leniently() {
        let read = |text: &str| serde_json::from_str::<CanvasTab>(text).unwrap();
        assert_eq!(read("\"agent\""), CanvasTab::Agent);
        assert_eq!(read("\"canvas\""), CanvasTab::Canvas);
        // A window saved before the tabs moved kept the inspector's tab here.
        assert_eq!(read("\"inspect\""), CanvasTab::Canvas);
    }

    fn frame(id: &str, room: &str, x: f64, y: f64, next: Option<&str>) -> Frame {
        Frame {
            id: id.into(),
            room: room.into(),
            name: id.to_uppercase(),
            heading: format!("{id} heading"),
            action: format!("go {id}"),
            next: next.map(str::to_owned),
            x,
            y,
            kind: "screen".into(),
            style: "project".into(),
            ..Default::default()
        }
    }

    fn sample() -> Canvas {
        Canvas {
            revision: 3,
            rooms: vec![
                Room {
                    id: "a".into(),
                    title: "Quick invite".into(),
                    role: "proposal".into(),
                    current: true,
                    stamp: "A".into(),
                    ..Default::default()
                },
                Room {
                    id: "b".into(),
                    title: "Roles first".into(),
                    role: "proposal".into(),
                    stamp: "B".into(),
                    ..Default::default()
                },
            ],
            frames: vec![
                frame("start", "a", 55., 123., Some("invite")),
                frame("invite", "a", 310., 123., Some("done")),
                frame("done", "a", 310., 386., Some("start")),
                frame("roles", "b", 555., 123., None),
            ],
            pending: None,
        }
    }

    #[test]
    fn the_page_reads_leniently() {
        let page: CanvasPage = serde_json::from_value(json!({
            "canvas": { "revision": 2, "rooms": [{ "id": "a", "title": "A", "role": "app", "stamp": "App", "extra": 1 }],
              "frames": [{ "id": "f", "room": "a", "name": "Home", "x": 10, "y": 20, "next": null, "kind": "html", "html": "<p>" }],
              "pending": { "id": "c", "summary": "Edited Home", "baseRevision": 2, "ops": [] } },
            "preview": null,
            "history": [{ "revision": 1, "title": "Mapped", "author": "agent", "at": "now" }],
            "links": { "conversationId": "pconv_1" }
        }))
        .unwrap();
        assert_eq!(page.canvas.frames[0].kind, "html");
        assert_eq!(page.canvas.frames[0].next(), None);
        assert_eq!(page.canvas.pending.as_ref().unwrap().base_revision, 2);
        assert_eq!(page.history[0].label(), "1 · Agent · Mapped");
        assert_eq!(page.links.conversation_id.as_deref(), Some("pconv_1"));
        assert_eq!(page.canvas.rooms[0].state(), "• The app as it is");
    }

    #[test]
    fn a_room_outline_wraps_its_frames_with_the_legend_on_top() {
        let canvas = sample();
        let rect = canvas.room_rect("a").unwrap();
        assert_eq!(rect, Rect::new(33., 71., 572., 614.));
        assert!(canvas.room_rect("nope").is_none());
        assert_eq!(canvas.bounds().unwrap().max_x, 555. + FRAME_W + ROOM_PAD);
    }

    #[test]
    fn the_entry_is_the_frame_nothing_links_to_else_the_top_left() {
        let mut canvas = sample();
        // a loops start → invite → done → start: nothing is unlinked, so top-left wins.
        assert_eq!(canvas.entry("a").unwrap().id, "start");
        canvas.frames[2].next = None;
        assert_eq!(canvas.entry("a").unwrap().id, "start");
        assert_eq!(canvas.entry("b").unwrap().id, "roles");
        assert!(canvas.entry("none").is_none());
    }

    #[test]
    fn links_route_by_where_the_target_is() {
        let canvas = sample();
        let routes = connectors(&canvas, |_| true);
        assert_eq!(routes.len(), 3);
        // start → invite: a forward curve from the right edge to the left edge.
        let (forward, label, alternative) = &routes[0];
        assert_eq!(forward.start, (55. + FRAME_W, 123. + FRAME_H - 23.));
        assert_eq!(forward.end(), (310., 123. + TAG_H + (FRAME_H - TAG_H) / 2.));
        assert!(matches!(forward.segments[0], Segment::Cubic { .. }));
        assert_eq!(label, "go start");
        assert!(!alternative);
        // invite → done is straight below.
        assert_eq!(
            routes[1].0.segments,
            vec![Segment::Line((310. + FRAME_W / 2., 386. + 4.))]
        );
        // done → start returns to the entry: dashed, under both.
        let restart = &routes[2].0;
        assert!(restart.restart);
        assert_eq!(restart.segments.len(), 3);
        assert_eq!(restart.label_at.1, 386. + FRAME_H + 19. - 4.);
    }

    #[test]
    fn a_return_to_a_frame_straight_above_runs_between_the_facing_edges() {
        let route = connector(
            &frame("b", "a", 0., 400., None),
            &frame("a", "a", 0., 0., None),
            true,
        );
        assert!(route.restart);
        assert_eq!(route.start, (FRAME_W / 2., 400.));
        assert_eq!(route.end(), (FRAME_W / 2., FRAME_H));
    }

    #[test]
    fn a_link_back_to_the_left_leaves_from_the_left_edge() {
        let route = connector(
            &frame("b", "a", 500., 0., None),
            &frame("a", "a", 0., 0., None),
            false,
        );
        assert_eq!(route.start, (500., FRAME_H - 23.));
        assert_eq!(route.end(), (FRAME_W, TAG_H + (FRAME_H - TAG_H) / 2.));
    }

    #[test]
    fn playing_follows_each_action_link() {
        let canvas = sample();
        assert_eq!(advance(&canvas, "start").unwrap().id, "invite");
        assert!(advance(&canvas, "roles").is_none());
        assert!(advance(&canvas, "ghost").is_none());
    }

    #[test]
    fn destinations_stay_inside_the_room() {
        let canvas = sample();
        let ids: Vec<_> = canvas
            .destinations(&canvas.frames[0])
            .iter()
            .map(|f| f.id.clone())
            .collect();
        assert_eq!(ids, ["invite", "done"]);
    }

    #[test]
    fn rows_read_as_a_comparable_text() {
        let rows = sample().rows();
        assert!(rows.starts_with(
            "A · Quick invite • Current\n  START · start heading → INVITE · go start · 55, 123"
        ));
        assert_eq!(Canvas::default().rows(), "Empty canvas");
    }

    #[test]
    fn edits_are_worded_as_operations() {
        assert_eq!(
            set_text("f", Layer::Action, "Send"),
            json!({ "op": "frame.update", "frame": "f", "action": "Send" })
        );
        assert_eq!(
            link("f", None),
            json!({ "op": "frame.update", "frame": "f", "next": null })
        );
        assert_eq!(
            move_to("f", 10.4, 20.6),
            json!({ "op": "frame.update", "frame": "f", "x": 10.0, "y": 21.0 })
        );
        assert_eq!(set_style("f", true)["style"], "local");
        assert_eq!(
            ops_body(vec![remove_frame("f")], Some("Removed"), false),
            json!({ "ops": [{ "op": "frame.remove", "frame": "f" }], "title": "Removed" })
        );
        assert_eq!(combine(&["a".into()], "Mix")["frames"], json!(["a"]));
    }

    #[test]
    fn a_long_page_stretches_its_frame_to_show_all_of_it() {
        let page = |w: f64, h: f64| {
            let mut frame = Frame::default();
            frame.kind = "design".into();
            frame.height_for(Some((w, h)))
        };
        assert_eq!(page(1280., 960.), FRAME_H);
        assert_eq!(page(1320., 600.), FRAME_H);
        assert_eq!(page(1280., 5120.), TAG_H + 5120. * FRAME_W / 1280.);
        assert_eq!(Frame::default().height(), FRAME_H);
    }

    #[test]
    fn element_edits_are_drafted_and_a_committed_draft_becomes_a_task() {
        let node_edit = vec![json!({ "op": "node.remove", "frame": "f", "node": "n" })];
        assert!(edits_elements(&node_edit));
        assert!(!edits_elements(&[move_to("f", 1., 2.)]));
        assert_eq!(ops_body(node_edit, None, true)["draft"], json!(true));
        assert!(ops_body(vec![], None, false).get("draft").is_none());

        let task = draft_task("p1", "Removed Text from Home", RequestFields::default());
        assert!(task.get("adapter").is_none() && task.get("model").is_none());
        let chosen = draft_task(
            "p1",
            "x",
            RequestFields {
                adapter: Some("claude".into()),
                profile_id: Some("acct".into()),
                model: Some("claude-work".into()),
            },
        );
        assert_eq!(chosen["adapter"], "claude");
        assert_eq!(chosen["model"], "claude-work");
        assert_eq!(chosen["profileId"], "acct");
        assert_eq!(task["projectId"], "p1");
        assert_eq!(task["ticket"], true, "a committed draft starts as a ticket, through the workflow");
        assert_eq!(
            task["title"],
            "Update designed screens: Removed Text from Home"
        );
        assert!(task["objective"]
            .as_str()
            .unwrap()
            .contains("Removed Text from Home"));
        assert!(draft_task_title(&"x".repeat(500)).chars().count() == 120);
        let pending: Pending = serde_json::from_value(json!({ "author": "user" })).unwrap();
        assert!(pending.is_draft() && !Pending::default().is_draft());
    }
}

#[cfg(test)]
mod application_tests {
    use super::*;

    fn room(id: &str, role: &str, app: &str, application: &str) -> Room {
        Room {
            id: id.into(),
            role: role.into(),
            app: app.into(),
            application: application.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_room_belongs_to_its_application_and_unnamed_ones_to_the_first() {
        let canvas = Canvas {
            rooms: vec![
                room("web", "app", "", ""),
                room("mobile", "app", "", "ios"),
                room("p1", "proposal", "", ""),
                room("p2", "proposal", "mobile", ""),
            ],
            ..Default::default()
        };
        let apps = ["web-app".to_owned(), "ios".to_owned()];
        assert!(canvas.room_in_application("web", "web-app", &apps));
        assert!(canvas.room_in_application("p1", "web-app", &apps));
        assert!(canvas.room_in_application("mobile", "ios", &apps));
        assert!(canvas.room_in_application("p2", "ios", &apps));
        assert!(!canvas.room_in_application("p2", "web-app", &apps));
    }
}
