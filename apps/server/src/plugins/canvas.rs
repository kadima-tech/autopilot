//! The design canvas (`autopilot.canvas`), native in the server: the
//! document and its versions in the plugin's storage (`canvas_store`), the
//! routes the Canvas view edits it through (`routes::canvas`), and the same
//! operations as tools for the canvas agent. Every change is announced as a
//! `canvas` stream hint so open views re-read.
//!
//! A design ticket's sub-agent works on the ticket's isolated canvas: its
//! conversation names the ticket, and the tools resolve the canvas from it.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use autopilot_contracts::canvas::{app_frames, canvas_project, rounds_of, ticket_canvas_key, ticket_hints, ticket_views, CanvasDoc, CanvasFrame, FRAME_STEP_X, FRAME_WIDTH};
use autopilot_contracts::canvas_design::{design_guide, design_tokens, DESIGN_HEIGHT, DESIGN_WIDTH};
use base64::Engine;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::watch;

use super::canvas_store::{ApplyOutcome, CanvasStore, LiveBackend, StoreError};
use super::native::{param, plugin_log, tool_key, NativePlugin, NativeStorage, NativeTool, WorkflowCall};
use crate::domain::hosted_commands::Reach;
use crate::plugin_host::ToolCaller;

pub const CANVAS_PLUGIN_ID: &str = "autopilot.canvas";
/// The title of the project's canvas agent conversation.
pub const AGENT_TITLE: &str = "Design canvas";
/// How long a capture call waits for the screenshot before it finishes in the background.
const CAPTURE_WAIT: Duration = Duration::from_secs(45);
/// How long a finished render is kept for the agent to collect after a capture call timed out.
const RENDER_KEEP: Duration = Duration::from_secs(10 * 60);
/// How much of a frame's HTML the read tool returns; the agent sends whole pages back through apply.
const HTML_PREVIEW: usize = 1_500;

/// The canvas store over the plugin's storage in the server's database.
pub fn live_backend(db: &PgPool) -> LiveBackend<'_> {
    LiveBackend { storage: NativeStorage { db, plugin_id: CANVAS_PLUGIN_ID } }
}

fn read_tool() -> String {
    tool_key(CANVAS_PLUGIN_ID, "read")
}
fn apply_tool() -> String {
    tool_key(CANVAS_PLUGIN_ID, "apply")
}
fn capture_tool() -> String {
    tool_key(CANVAS_PLUGIN_ID, "capture")
}

/// The operations, worded once for the apply tool's usage.
const OPERATIONS: [&str; 13] = [
    r#"room.add {id, title, brief?, feature?, role?:"proposal"|"app", app?, application?}"#,
    "room.update {room, title?, brief?, feature?, app?}",
    "room.remove {room}",
    "room.current {room}",
    "room.merge {room}",
    "rooms.combine {id, title, frames:[frameId…], feature?, app?}",
    r#"frame.add {id, room, name, heading?, detail?, action?, next?, x?, y?, note?, proposal?, kind?:"screen"|"design"|"html"|"image", design?, html?, image?}"#,
    "frame.update {frame, …any frame.add field; next:null unlinks}",
    "frame.remove {frame}",
    "node.add {frame, parent, node, index?}",
    "node.update {frame, node, set:{…properties; null clears one}}",
    "node.move {frame, node, parent, index?}",
    "node.remove {frame, node}",
];

/// Where frames go, worded once for the apply tool's usage and a ticket's
/// note: the agent places frames freely; the canvas only keeps them apart.
fn placement() -> String {
    let screen = json!({ "id": "root", "type": "box", "width": DESIGN_WIDTH, "height": DESIGN_HEIGHT });
    let (_, tall) = autopilot_contracts::canvas::frame_size("design", Some(&screen));
    [
        "Placement: x,y is a frame's top-left on the canvas, in canvas units, not design points.".to_string(),
        format!("Every frame is drawn {FRAME_WIDTH} wide and as tall as its design scaled to that width (a {DESIGN_WIDTH}×{DESIGN_HEIGHT} screen is {tall} tall)."),
        format!("Put frames where they read best, for example {FRAME_STEP_X} apart in a row, or leave x,y out to place one beside its room's last frame (a new room starts below everything)."),
        "A frame that would land on another is moved right until it is clear; move frames with frame.update x,y.".to_string(),
    ]
    .join(" ")
}

/// How the app room is built: every screen rebuilt from canvas elements, the
/// screenshot only a reference the agent looks at.
fn app_discovery() -> String {
    [
        r#"Mapping the app: the app room shows the product as it is, each screen rebuilt as a design frame from canvas elements so every part can be selected; never put a screenshot or HTML page in it. Create it with room.add id "app", role "app" when missing. One app room per application; a proposal gives its app room id as app."#.to_string(),
        format!("To see a screen, render it with {}: it returns the screenshot as a file to open as your reference and never changes the canvas.", capture_tool()),
        "Rebuild it at the screenshot's size in points: chrome, navigation, lists, tabs, inputs, buttons, badges and text, with real labels and colours. Lay frames out left to right in the order a user meets them; set action to the control that leads on and next to the frame it opens.".to_string(),
        "Finish what was asked: map every screen (each tab and view reachable from the navigation) unless the user named some; never stop after the first screen to ask what next. Hand back only when all are done or one cannot be rendered, saying which.".to_string(),
        r#"Send a screen as one frame.add, then fix details with node operations. Where elements cannot express something (scrolling, a chart, a code view…), use the nearest one, note it on the frame starting "Gap:" and list the gaps in your reply."#.to_string(),
    ]
    .join(" ")
}

/// How a design ticket's sub-agent works on its isolated canvas: rounds as
/// rooms, proposals in them. The canvas agent's instructions are at the
/// host's limit, so the read tool returns this as the ticket's note.
pub fn ticket_rounds() -> String {
    let read = read_tool();
    [
        format!(r#"On a design ticket's isolated canvas ({read} returns "ticket"), every change applies at once and never touches the app."#),
        format!(r#"Your grounding is the application canvas: "app.screens" holds whole the app screens the ticket affects (ids in "app.grounding", the view it was picked up for first), "app.more" lists every other app screen; read any of them with {read} '{{"screens":[id…]}}' for context or inspiration."#),
        "Base every proposal on the grounding screens as they are: keep their chrome, navigation, labels and tokens, and change only what the ticket asks. When no screen is grounded, first pick the screens the ticket affects from app.more and read them.".to_string(),
        r#"Each round is a proposal room titled "Round N" with id "round_N". A proposal is one whole direction and may span several screens and flow states: give every frame of one proposal the same "proposal" id (for example "r1_a") and link them with "next"; a single-screen proposal needs no "proposal" id. Put two to four distinct proposals in a round, each named for its idea with a one-line detail. The user chooses a proposal, never one of its screens, so never split a multi-screen proposal across ids or leave half of it behind."#.to_string(),
        r#"Iteration always spawns new proposals in a new round, never edits earlier rounds. The user's message names the mode: "change" (revise the named proposal as a new proposal), "reference" (use the named app screens as the starting point), "combine" (take the named elements from several proposals into one new proposal), "sketch" (build from the attached sketch), "edit" (the user edited a proposal directly: save the result as a new proposal in the new round), "area" (discuss and change only the selected area). Copy the source proposal's frames into the new round when the new proposal builds on them."#.to_string(),
        "Leave x,y out so each round's proposals sit side by side in a row below the round before; if you place them yourself, give each its own spot.".to_string(),
        "Add an image frame as a mock only when your harness can generate one; treat a sketch the user attaches as the starting point of the next round.".to_string(),
        placement(),
    ]
    .join(" ")
}

/// What the canvas agent is told, on top of the platform's canvas agent rules.
pub fn agent_instructions() -> String {
    [
        format!(r#"The design canvas is your shared workspace with the user. Read it first with {}; change it only with {}. Role "app" rooms hold the product as it is; "proposal" rooms are directions for a feature."#, read_tool(), apply_tool()),
        app_discovery(),
        "Design shotgun: for a new feature or an ambiguous request, propose 2-4 distinct directions, each its own proposal room with the same feature name, a brief and linked frames. Give rooms and frames ids to link them. New proposal rooms appear at once; changes to the app room or to rooms the user owns or made current wait for the user to apply them, so say so.".to_string(),
        "When the user picks a direction or combines frames, use room.current, rooms.combine and room.merge as they ask. Build screens as design frames; use image frames with a URL or data URI only for generated images in proposals, and open images the user attaches as references.".to_string(),
        design_guide(),
    ]
    .join(" ")
}

/* Design tickets ---------------------------------------------------------------- */

/// Open design tickets: not done or cancelled.
pub const OPEN_TICKETS: &str = "t.kind='design' and t.status not in ('done','cancelled')";

pub const TICKET_ROWS: &str = "select t.id,t.title,t.status,f.title as feature,
    (select r.context from design_reviews r where r.project_task_id=t.id order by r.updated_at desc limit 1) as context,
    (select pc.id from planning_conversations pc where pc.kind='canvas' and pc.design_task_id=t.id) as conversation_id
  from project_tasks t left join project_tasks f on f.id=t.design_for_task_id";

/// A design ticket as [`TICKET_ROWS`] reads it.
pub struct TicketRow {
    pub id: String,
    pub title: String,
    pub status: String,
    pub feature: Option<String>,
    pub context: Value,
    pub conversation_id: Option<String>,
}

impl TicketRow {
    pub fn from_row(row: &sqlx::postgres::PgRow) -> TicketRow {
        let fields = crate::db::node_row(row);
        let text = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_string);
        TicketRow {
            id: text("id").unwrap_or_default(),
            title: text("title").unwrap_or_default(),
            status: text("status").unwrap_or_default(),
            feature: text("feature"),
            context: fields.get("context").cloned().unwrap_or(Value::Null),
            conversation_id: text("conversation_id"),
        }
    }

    /// What the ticket's design context names, for finding the screens it affects on the app canvas.
    pub fn hints(&self) -> Vec<String> {
        ticket_hints(&self.context, &self.title, self.feature.as_deref())
    }
}

/// The design ticket a canvas works on, with what its design context names.
pub struct TargetTicket {
    pub id: String,
    pub title: String,
    pub hints: Vec<String>,
}

/// Which canvas a tool call works on: the project's, or the design ticket's isolated one its conversation is for.
pub struct CanvasTarget {
    pub key: String,
    pub ticket: Option<TargetTicket>,
}

/// `canvasTarget`: a design ticket's isolated canvas when the conversation is
/// that ticket's sub-agent, else the project's canvas.
pub async fn canvas_target(db: &PgPool, project_id: &str, conversation_id: Option<&str>) -> Result<CanvasTarget> {
    let project = CanvasTarget { key: project_id.to_string(), ticket: None };
    let Some(conversation_id) = conversation_id else { return Ok(project) };
    let sql = format!("{TICKET_ROWS} join planning_conversations pc on pc.design_task_id=t.id where pc.id=$1 and pc.kind='canvas' and pc.project_id=$2");
    let Some(row) = sqlx::query(&sql).bind(conversation_id).bind(project_id).fetch_optional(db).await? else { return Ok(project) };
    let row = TicketRow::from_row(&row);
    Ok(CanvasTarget { key: ticket_canvas_key(project_id, &row.id), ticket: Some(TargetTicket { hints: row.hints(), id: row.id, title: row.title }) })
}

/* What the tools return ---------------------------------------------------------- */

/// A frame as the read tool returns it: HTML pages and data URIs shortened.
fn shown(frame: &CanvasFrame) -> Value {
    let mut value = serde_json::to_value(frame).unwrap_or(Value::Null);
    let html = frame.html.encode_utf16().count();
    if html > HTML_PREVIEW {
        value["html"] = json!(format!("{}… ({html} characters; send the whole page to replace it)", autopilot_contracts::js::truncate(&frame.html, HTML_PREVIEW)));
    }
    if frame.image.starts_with("data:") {
        value["image"] = json!(format!("{}… (data URI)", autopilot_contracts::js::truncate(&frame.image, 40)));
    }
    value
}

/// `appGrounding`: the app screens a design ticket affects, then any its
/// sub-agent asked for, whole; every other app screen by id and name.
pub async fn app_grounding(store: &CanvasStore<'_>, target: &CanvasTarget, requested: &[String]) -> Result<Value> {
    let doc = store.read(canvas_project(&target.key)).await?;
    let frames = app_frames(&doc.rooms, &doc.frames);
    let hints = target.ticket.as_ref().map(|ticket| ticket.hints.clone()).unwrap_or_default();
    let affected = ticket_views(&frames, store.link(&target.key).await?.as_ref(), &hints);
    let affected_ids: Vec<&str> = affected.iter().map(|frame| frame.id.as_str()).collect();
    let asked: Vec<&CanvasFrame> = frames.iter().filter(|frame| requested.contains(&frame.id) && !affected_ids.contains(&frame.id.as_str())).collect();
    let whole: Vec<&CanvasFrame> = affected.iter().chain(asked).collect();
    let not_found: Vec<&String> = requested.iter().filter(|id| !frames.iter().any(|frame| &&frame.id == id)).collect();
    let mut grounding = json!({
        "grounding": affected_ids,
        "screens": whole.iter().map(|frame| shown(frame)).collect::<Vec<_>>(),
        "more": frames.iter().filter(|frame| !whole.iter().any(|kept| kept.id == frame.id)).map(|frame| json!({ "id": frame.id, "name": frame.name })).collect::<Vec<_>>(),
    });
    if !not_found.is_empty() {
        grounding["notFound"] = json!(not_found);
    }
    Ok(grounding)
}

/// The document as the read tool returns it; a ticket's canvas with its rounds and app grounding.
pub fn readable(doc: &CanvasDoc, ticket: Option<&TargetTicket>, app: Option<Value>) -> Value {
    let mut out = Map::new();
    if let Some(ticket) = ticket {
        out.insert("ticket".into(), json!({ "id": ticket.id, "title": ticket.title, "note": ticket_rounds() }));
        let rounds: Vec<Value> = rounds_of(&doc.rooms, &doc.frames)
            .iter()
            .map(|round| {
                let proposals: Vec<Value> = round.proposals.iter().map(|unit| json!({ "proposal": unit.key, "frames": unit.frames.iter().map(|frame| &frame.id).collect::<Vec<_>>() })).collect();
                json!({ "room": round.room.id, "number": round.number, "proposals": proposals })
            })
            .collect();
        out.insert("rounds".into(), Value::Array(rounds));
        if let Some(app) = app {
            out.insert("app".into(), app);
        }
    }
    out.insert("revision".into(), json!(doc.revision));
    out.insert("rooms".into(), serde_json::to_value(&doc.rooms).unwrap_or(Value::Null));
    out.insert("frames".into(), Value::Array(doc.frames.iter().map(shown).collect()));
    out.insert("pending".into(), doc.pending.as_ref().map_or(Value::Null, |pending| json!({ "summary": pending.summary, "baseRevision": pending.base_revision })));
    out.insert("tokens".into(), design_tokens());
    Value::Object(out)
}

fn issues(prefix: &str, path: &str, message: &str) -> Value {
    json!({ "error": format!("The {prefix} is not valid: {path}: {message}") })
}

/// `ReadInput`: on a ticket's canvas, more app screens to read whole.
fn read_screens(input: &Value) -> Result<Vec<String>, Value> {
    let Some(screens) = input.get("screens").filter(|screens| !screens.is_null()) else { return Ok(Vec::new()) };
    let Some(list) = screens.as_array() else { return Err(issues("read", "screens", "Expected an array")) };
    if list.len() > 20 {
        return Err(issues("read", "screens", "Name at most 20 screens"));
    }
    list.iter()
        .enumerate()
        .map(|(index, id)| match id.as_str().map(str::trim) {
            Some(id) if !id.is_empty() && id.encode_utf16().count() <= 64 => Ok(id.to_string()),
            _ => Err(issues("read", &format!("screens.{index}"), "Use 1 to 64 characters")),
        })
        .collect()
}

/// Apply an agent's batch and say what happened in the words the tools return.
pub async fn apply_as_agent(store: &CanvasStore<'_>, target: &CanvasTarget, ops: &Value, title: Option<&str>) -> Result<Value> {
    match store.apply(&target.key, ops, "agent", title, false, target.ticket.is_some()).await {
        Ok(ApplyOutcome::Pending { canvas, summary }) => Ok(json!({ "state": "pending", "revision": canvas.revision, "summary": summary, "note": "Waiting for the user to apply it in the Canvas view." })),
        Ok(ApplyOutcome::Applied(canvas)) => Ok(json!({ "state": "applied", "revision": canvas.revision })),
        Err(StoreError::Invalid(issue)) => Ok(json!({ "error": format!("The operations are not valid: {issue}") })),
        Err(StoreError::Failed(error)) => Err(error),
        Err(refused) => Ok(json!({ "error": refused.to_string() })),
    }
}

/* Capture ------------------------------------------------------------------------- */

type Rendered = Option<Result<Arc<Vec<u8>>, String>>;

/// A screen render, shared by the calls that ask for the same screen while it runs and kept a while after.
pub struct Render {
    result: watch::Receiver<Rendered>,
    done: Option<Instant>,
}

pub type Renders = Mutex<HashMap<String, Render>>;

static RENDERS: LazyLock<Renders> = LazyLock::new(Default::default);

/// A file name for a screen's reference: its route or name as letters, digits and dashes.
pub fn reference_name(screen: &str) -> String {
    let mut slug = String::new();
    for c in screen.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(60).collect();
    format!("{}.png", if slug.is_empty() { "screen" } else { &slug })
}

/// The tool result carrying a render: the PNG as a file the `autopilot tool` command writes beside the agent.
fn reference_result(screen: &str, png: &[u8]) -> Value {
    json!({
        "screen": screen,
        "files": [{ "name": reference_name(screen), "mime": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(png) }],
        "note": "Open the file: it is a reference for rebuilding the screen from canvas elements, not something to put on the canvas.",
    })
}

/// The render for `key`: the one running or kept, else a new one `start` begins.
fn rendering(renders: &'static Renders, key: &str, start: impl FnOnce() -> BoxFuture<'static, Result<Vec<u8>, String>>) -> watch::Receiver<Rendered> {
    let mut entries = renders.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    entries.retain(|_, kept| kept.done.is_none_or(|done| done.elapsed() <= RENDER_KEEP));
    if let Some(found) = entries.get(key) {
        return found.result.clone();
    }
    let (sender, result) = watch::channel(None);
    entries.insert(key.to_string(), Render { result: result.clone(), done: None });
    let work = start();
    let key = key.to_string();
    crate::profile_scope::spawn(async move {
        let outcome = work.await;
        {
            let mut entries = renders.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match &outcome {
                Ok(_) => {
                    if let Some(entry) = entries.get_mut(&key) {
                        entry.done = Some(Instant::now());
                    }
                }
                Err(error) => {
                    entries.remove(&key);
                    plugin_log(CANVAS_PLUGIN_ID, &format!("Rendering a screen for the canvas failed: {error}"));
                }
            }
        }
        let _ = sender.send(Some(outcome.map(Arc::new)));
    });
    result
}

/// The capture tool's answer: the render when it finishes within `wait`, else
/// a note to call again for it.
pub async fn capture_screen(renders: &'static Renders, key: &str, screen: &str, wait: Duration, start: impl FnOnce() -> BoxFuture<'static, Result<Vec<u8>, String>>) -> Value {
    let mut result = rendering(renders, key, start);
    let finished = tokio::time::timeout(wait, async { result.wait_for(Option::is_some).await.ok().and_then(|done| done.clone()) }).await;
    match finished {
        Ok(Some(Ok(png))) => reference_result(screen, &png),
        Ok(Some(Err(error))) => json!({ "error": error }),
        _ => json!({ "state": "rendering", "screen": screen, "note": format!("\"{screen}\" is still rendering. Call {} again with the same screen in a minute to collect it.", capture_tool()) }),
    }
}

/// `CaptureInput`: the screen to render.
fn capture_input(input: &Value) -> Result<String, Value> {
    match input.get("screen").and_then(Value::as_str).map(str::trim) {
        Some(screen) if !screen.is_empty() && screen.encode_utf16().count() <= 200 => Ok(screen.to_string()),
        Some(screen) if !screen.is_empty() => Err(issues("capture", "screen", "Use at most 200 characters")),
        _ => Err(issues("capture", "screen", "Name the screen (its route or name) to render")),
    }
}

async fn capture(reach: &Reach<'_>, input: &Value, caller: &ToolCaller) -> Value {
    let screen = match capture_input(input) {
        Ok(screen) => screen,
        Err(error) => return error,
    };
    let key = format!("{}\u{0}{}\u{0}{screen}", caller.project_id, caller.workstream_id.as_deref().unwrap_or_default());
    let hub = reach.host.worker_hub();
    let (project_id, wanted) = (caller.project_id.clone(), screen.clone());
    capture_screen(&RENDERS, &key, &screen, CAPTURE_WAIT, move || {
        Box::pin(async move {
            let Some(hub) = hub else { return Err("This server holds no worker connections, so the project's screens cannot be rendered.".to_string()) };
            crate::domain::design_grounding::render_screen(&hub, &project_id, &wanted).await
        })
    })
    .await
}

/* The plugin ----------------------------------------------------------------------- */

const ROLES: &[&str] = &["canvas"];

static READ_USAGE: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"autopilot tool {} '{{}}' — returns {{revision, rooms, frames, pending, tokens}}. Rooms with role "app" hold the product as it is; "proposal" rooms are directions for a feature. A frame's next is the frame its action leads to. On a design ticket's canvas it adds {{ticket, rounds, app}}: app.screens are the app screens the ticket affects; add '{{"screens":[id…]}}' to read others from app.more."#,
        read_tool()
    )
});
static APPLY_USAGE: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"autopilot tool {} '{{"title":"…","ops":[…]}}' — ops is a list, applied together or not at all: {}. {} Returns {{state:"applied"}} or {{state:"pending"}} when the user must apply it, or {{error}}."#,
        apply_tool(),
        OPERATIONS.join("; "),
        placement()
    )
});
static CAPTURE_USAGE: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"autopilot tool {} '{{"screen":"<route or screen name>"}}' — renders the screen and returns {{screen, files:[{{name, path}}]}}: open the PNG at path as your reference. Returns {{state:"rendering"}} when it is still rendering (call again with the same screen to collect it), or {{error}}."#,
        capture_tool()
    )
});

pub struct CanvasPlugin;

impl CanvasPlugin {
    async fn call(&self, reach: &Reach<'_>, tool_id: &str, input: Value, caller: &ToolCaller) -> Result<Value> {
        if tool_id == "capture" {
            return Ok(capture(reach, &input, caller).await);
        }
        let backend = live_backend(reach.db);
        let store = CanvasStore { backend: &backend };
        let target = canvas_target(reach.db, &caller.project_id, caller.conversation_id.as_deref()).await?;
        match tool_id {
            "read" => {
                let doc = store.read(&target.key).await?;
                let Some(ticket) = &target.ticket else { return Ok(readable(&doc, None, None)) };
                let screens = match read_screens(&input) {
                    Ok(screens) => screens,
                    Err(error) => return Ok(error),
                };
                let app = app_grounding(&store, &target, &screens).await?;
                Ok(readable(&doc, Some(ticket), Some(app)))
            }
            "apply" => apply_as_agent(&store, &target, input.get("ops").unwrap_or(&Value::Null), input.get("title").and_then(Value::as_str)).await,
            other => anyhow::bail!("This plugin has no tool \"{other}\"."),
        }
    }
}

impl NativePlugin for CanvasPlugin {
    fn id(&self) -> &'static str {
        CANVAS_PLUGIN_ID
    }

    fn workflow_event<'a>(&'a self, _reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { anyhow::bail!("The canvas does not handle \"{}\".", call.event) })
    }

    fn tools(&self) -> Vec<NativeTool> {
        vec![
            NativeTool {
                id: "read",
                name: "Read the design canvas",
                description: "The project's design canvas: its rooms (the app and the proposed directions), frames and links.",
                usage: READ_USAGE.as_str(),
                permission: "design:read",
                parameters: json!([param("screens", "array", "On a design ticket's canvas: ids of more app screens to read whole, from app.more.", false)]),
                roles: ROLES,
                checks_availability: false,
            },
            NativeTool {
                id: "apply",
                name: "Change the design canvas",
                description: "Apply a batch of operations to the project's design canvas, the same operations the user's edits use.",
                usage: APPLY_USAGE.as_str(),
                permission: "design:write",
                parameters: json!([param("ops", "array", "The operations, in order.", true), param("title", "string", "One line saying what the change does, shown in history.", false)]),
                roles: ROLES,
                checks_availability: false,
            },
            NativeTool {
                id: "capture",
                name: "Render a screen of the app",
                description: "Screenshot one screen of the project's product with its playbook's capture command, as a reference for rebuilding it from canvas elements. It never changes the canvas.",
                usage: CAPTURE_USAGE.as_str(),
                permission: "design:read",
                parameters: json!([param("screen", "string", "The screen to render: its route or name, as the playbook's capture command takes it.", true)]),
                roles: ROLES,
                checks_availability: false,
            },
        ]
    }

    fn call_tool<'a>(&'a self, reach: &'a Reach<'a>, tool_id: &'a str, input: Value, caller: &'a ToolCaller) -> BoxFuture<'a, Result<Value>> {
        Box::pin(self.call(reach, tool_id, input, caller))
    }

    fn agents(&self) -> Vec<(String, String)> {
        vec![("canvas".to_string(), agent_instructions())]
    }
}

#[cfg(test)]
mod tests;
