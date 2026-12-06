//! The Canvas view: the project's design canvas, which the user and the
//! design agent edit with the same operations. Rooms hold the app as it is
//! and the directions proposed for new features; frames are screens whose
//! actions link into flows. The view lays them out on an infinite canvas
//! (`board`), edits the selection in the inspector (`inspector`), talks to
//! the design agent through a composer that stays at the bottom of both tabs
//! (`agent`), and plays
//! a room's flow, shows a room full screen and compares versions in
//! overlays (`overlays`). Design tickets are picked up from the canvas and
//! open on an isolated canvas of their own, paired with their design
//! sub-agent (`ticket`, rules in `tickets`). The rules and payloads are in
//! `model`; the document lives in the plugin's server half (`apps/server/src/plugins/canvas.rs`).

mod agent;
mod artboard;
mod bench;
mod board;
mod chrome;
mod design;
mod draft;
mod elements;
mod inspector;
mod model;
mod overlays;
mod plugin;
mod sheet;
mod ticket;
mod tickets;

pub use plugin::CanvasPlugin;

/// A design frame's screen from a canvas page (`GET /api/canvas/:projectId`),
/// drawn at `scale` the way the canvas draws it, with its size in points: what
/// the `design` example captures to compare a rebuilt screen with the real one.
pub fn render_design_frame(
    page: &Value,
    frame: &str,
    scale: f32,
    window: &Window,
) -> Option<(gpui::AnyElement, (f32, f32))> {
    let tokens: design::Tokens = serde_json::from_value(page["tokens"].clone()).ok()?;
    let found = page["canvas"]["frames"]
        .as_array()?
        .iter()
        .find(|candidate| candidate["id"] == frame)?;
    let design = design::Design::read(&found["design"])?;
    let laid = Rc::new(artboard::Laid::new(design::layout::layout(
        &design.root,
        &tokens,
        &mut artboard::TextMeasure::new(window),
    )));
    let images = HashMap::new();
    let art = artboard::Art {
        root: &design.root,
        laid: &laid,
        tokens: &tokens,
        scale,
        wire: false,
        images: &images,
        selected: None,
        on_pick: None,
    };
    let size = (laid.w as f32 * scale, laid.h as f32 * scale);
    Some((artboard::render(art).into_any_element(), size))
}

use autopilot_chat::{chat_view, ApiChatSource, ChatView, Transcript, WidgetRegistry};
use autopilot_kit::planning_chat::PlanningBackend;
use autopilot_kit::screen::{self, Coalesced, ScreenEvent};
use autopilot_shared::api::{encode as path, ApiClient, ApiResult};
use autopilot_shared::images::image_source;
use autopilot_shared::planning::PlanningConversation;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::viewport::{Rect, Viewport, ZoomRange};
use autopilot_ui::images::{self, Picture};
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::web_preview;
use autopilot_ui::TextInput;
use design::Tokens;
use gpui::{
    prelude::*, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels,
    Subscription, Window,
};
use model::{
    Canvas, CanvasPage, CanvasTab, InspectorTab, Layer, Representation, VersionPage, STALE, ZOOM,
};
use serde_json::{json, Value};
use sheet::Pick;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// The intent that opens the Canvas view on a project.
pub const CANVAS_OPEN: &str = "canvas.open";

/// One undoable edit: the versions on either side of it.
#[derive(Debug, Clone)]
struct Step {
    before: u64,
    after: u64,
    title: String,
}

/// A pointer drag on the canvas.
#[derive(Debug, Clone)]
enum Drag {
    Pan {
        from: (f64, f64),
        pan: (f64, f64),
        moved: bool,
    },
    Frame {
        id: String,
        from: (f64, f64),
        origin: (f64, f64),
        moved: bool,
    },
    /// An element of the selected design frame, carried to a new place.
    Node {
        frame: String,
        node: String,
        from: (f64, f64),
        moved: bool,
    },
}

/// What is open over the canvas.
#[derive(Debug, Clone)]
enum Overlay {
    /// A room's frames at a readable size.
    Focus(String),
    /// Playing a room's flow from one frame; `dead_end` after an unlinked action.
    Play {
        room: String,
        frame: String,
        dead_end: bool,
    },
    /// Two versions side by side.
    History { before: u64, after: u64 },
    /// The agent's pending change against the canvas.
    Compare,
}

/// The design agent's conversation: the whole of it in the Agent tab, and
/// just its composer under the canvas, so one composer (and its draft) stays
/// at the bottom whichever tab is open.
struct AgentChat {
    conversation_id: String,
    chat: Entity<ChatView<ApiChatSource>>,
    /// Repaints the canvas as the conversation moves, for its progress.
    _observe: Subscription,
}

/// The inspector's fields; each applies on Enter.
struct Fields {
    label: Entity<TextInput>,
    x: Entity<TextInput>,
    y: Entity<TextInput>,
    note: Entity<TextInput>,
    combine: Entity<TextInput>,
}

pub struct CanvasScreen {
    client: ApiClient,
    links: LinkHandler,
    registry: Rc<WidgetRegistry>,
    focus: FocusHandle,
    project: Option<String>,
    project_name: String,
    /// The project's applications, project-wide, and the one the canvas shows.
    applications: Vec<autopilot_shared::api::ProjectApplication>,
    application: Option<String>,
    page: Option<CanvasPage>,
    reads: Coalesced,
    error: Option<String>,
    busy: bool,
    selected: Option<String>,
    /// The element selected in the selected design frame.
    node: Option<String>,
    /// Frames shift-clicked for combining, in the order picked.
    picked: Vec<String>,
    layer: Layer,
    repr: Representation,
    tab: CanvasTab,
    inspector: InspectorTab,
    hand: bool,
    space: bool,
    viewport: Viewport,
    /// The canvas's bounds as last painted, for zooming at the pointer and Fit.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Fit once the first document and the first layout are both in.
    fitted: bool,
    drag: Option<Drag>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    overlay: Option<Overlay>,
    /// Versions read for the comparison; `None` while one is loading.
    versions: HashMap<u64, Option<Canvas>>,
    images: HashMap<String, Picture>,
    /// The design tokens from the last page read.
    tokens: Rc<Tokens>,
    /// Each design's layout, by frame and fingerprint: laid out once per
    /// change, so zooming only scales it.
    layouts: RefCell<HashMap<(String, u64), Rc<artboard::Laid>>>,
    /// Frame times and the scripted run, when asked for (see `bench`).
    probe: Option<Rc<bench::Probe>>,
    /// `AUTOPILOT_CANVAS_ZOOM`: the first Fit, zoomed by this.
    initial_zoom: Option<f64>,
    /// The inspector's field for each element property, made when first shown.
    prop_fields: HashMap<&'static str, Entity<TextInput>>,
    fields: Fields,
    agent: Option<AgentChat>,
    starting_agent: bool,
    /// A request to send once the agent's conversation is open.
    agent_request: Option<String>,
    /// The design ticket open on its isolated canvas, over the application canvas.
    ticket: Option<ticket::OpenTicket>,
    /// The ticket the window had open, reopened once the canvas lists it.
    reopen: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ScreenEvent> for CanvasScreen {}

impl CanvasScreen {
    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        registry: Rc<WidgetRegistry>,
        repr: Representation,
        tab: CanvasTab,
        inspector: InspectorTab,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |placeholder: &str, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_owned();
            cx.new(|cx| TextInput::new(placeholder, cx))
        };
        let fields = Fields {
            label: field("Label · Enter to apply", cx),
            x: field("X", cx),
            y: field("Y", cx),
            note: field("Add a note", cx),
            combine: field("New direction's name", cx),
        };
        let stills = web_preview::stills(cx);
        let subscriptions = vec![
            Self::on_submit(&fields.label, cx, Self::apply_label),
            Self::on_submit(&fields.x, cx, Self::apply_position),
            Self::on_submit(&fields.y, cx, Self::apply_position),
            Self::on_submit(&fields.note, cx, Self::apply_note),
            Self::on_submit(&fields.combine, cx, Self::combine_picked),
            // An HTML screen's still landing repaints its frame.
            cx.observe(&stills, |_, _, cx| cx.notify()),
        ];
        Self {
            client,
            links,
            registry,
            focus: cx.focus_handle(),
            project: None,
            project_name: String::new(),
            applications: Vec::new(),
            application: None,
            page: None,
            reads: Coalesced::default(),
            error: None,
            busy: false,
            selected: None,
            node: None,
            picked: Vec::new(),
            layer: Layer::Heading,
            repr,
            tab,
            inspector,
            hand: false,
            space: false,
            viewport: Viewport::default(),
            bounds: Rc::default(),
            fitted: false,
            drag: None,
            undo: Vec::new(),
            redo: Vec::new(),
            overlay: None,
            versions: HashMap::new(),
            images: HashMap::new(),
            tokens: Rc::default(),
            layouts: RefCell::default(),
            probe: bench::Probe::from_env(),
            initial_zoom: bench::Probe::initial_zoom(),
            prop_fields: HashMap::new(),
            fields,
            agent: None,
            starting_agent: false,
            agent_request: None,
            ticket: None,
            reopen: None,
            _subscriptions: subscriptions,
        }
    }

    fn on_submit(
        input: &Entity<TextInput>,
        cx: &mut Context<Self>,
        apply: fn(&mut Self, &mut Context<Self>),
    ) -> Subscription {
        cx.subscribe(
            input,
            move |this, _, _: &autopilot_ui::text_input::InputEvent, cx| apply(this, cx),
        )
    }

    pub fn repr(&self) -> Representation {
        self.repr
    }

    /// The tab the window remembers.
    pub fn tab(&self) -> CanvasTab {
        self.tab
    }

    /// The inspector tab the window remembers.
    pub fn inspector(&self) -> InspectorTab {
        self.inspector
    }

    fn canvas(&self) -> Option<&Canvas> {
        self.page.as_ref().map(|page| &page.canvas)
    }

    /// The document on the board: the open ticket's isolated canvas (once
    /// read) in place of the application canvas.
    fn board_canvas(&self) -> Option<&Canvas> {
        match &self.ticket {
            Some(open) => open.page.as_ref().map(|page| &page.canvas),
            None => self.canvas(),
        }
    }

    /// The document on the board, to move a frame on while it is dragged.
    fn board_canvas_mut(&mut self) -> Option<&mut Canvas> {
        match &mut self.ticket {
            Some(open) => open.page.as_mut().map(|page| &mut page.canvas),
            None => self.page.as_mut().map(|page| &mut page.canvas),
        }
    }

    /// Mid-drag, where the pointer has the dragged frame on the board, so a
    /// read of the document that lands meanwhile keeps it there.
    fn dragged_at(&self) -> Option<(String, f64, f64)> {
        let Some(Drag::Frame { id, .. }) = &self.drag else {
            return None;
        };
        let frame = self.board_canvas()?.frame(id)?;
        Some((frame.id.clone(), frame.x, frame.y))
    }

    /// Put the dragged frame back where the pointer has it after a read.
    fn keep_dragged(&mut self, dragged: Option<(String, f64, f64)>) {
        let Some((id, x, y)) = dragged else {
            return;
        };
        if let Some(frame) = self
            .board_canvas_mut()
            .and_then(|canvas| canvas.frames.iter_mut().find(|frame| frame.id == id))
        {
            (frame.x, frame.y) = (x, y);
        }
    }

    fn selected_frame(&self) -> Option<&model::Frame> {
        self.canvas()?.frame(self.selected.as_deref()?)
    }

    /// The selected element, in the selected design frame.
    fn selected_node(&self) -> Option<(&model::Frame, &design::Node)> {
        let frame = self.selected_frame()?;
        let node = frame.design.as_ref()?.root.find(self.node.as_deref()?)?;
        Some((frame, node))
    }

    /// A design frame's layout, computed once per change of its design.
    fn laid_out(&self, frame: &model::Frame, window: &Window) -> Option<Rc<artboard::Laid>> {
        if frame.kind != "design" {
            return None;
        }
        let design = frame.design.as_ref()?;
        let key = (frame.id.clone(), design.fingerprint);
        if let Some(laid) = self.layouts.borrow().get(&key) {
            return Some(laid.clone());
        }
        let laid = Rc::new(artboard::Laid::new(design::layout::layout(
            &design.root,
            &self.tokens,
            &mut artboard::TextMeasure::new(window),
        )));
        let mut layouts = self.layouts.borrow_mut();
        // Old versions' layouts go once the cache grows past any one canvas.
        if layouts.len() > 400 {
            layouts.clear();
        }
        layouts.insert(key, laid.clone());
        Some(laid)
    }

    /* Loading -------------------------------------------------------------- */

    /// The project's applications; the canvas keeps the chosen one while it
    /// still exists, else shows the first.
    pub fn set_applications(
        &mut self,
        applications: Vec<autopilot_shared::api::ProjectApplication>,
        cx: &mut Context<Self>,
    ) {
        if self.applications == applications {
            return;
        }
        self.applications = applications;
        let kept = self.application.as_ref().is_some_and(|id| self.applications.iter().any(|app| &app.id == id));
        if !kept {
            self.application = self.applications.first().map(|app| app.id.clone());
        }
        cx.notify();
    }

    pub(crate) fn select_application(&mut self, id: String, cx: &mut Context<Self>) {
        if self.application.as_deref() == Some(id.as_str()) {
            return;
        }
        self.application = Some(id);
        self.selected = None;
        self.node = None;
        self.picked.clear();
        self.fitted = false;
        cx.notify();
    }

    /// Whether the board draws this room: every room on a ticket's isolated
    /// canvas or in a project without applications, else those of the
    /// application chosen in the dropdown.
    pub(crate) fn shows_room(&self, canvas: &model::Canvas, room: &str) -> bool {
        if self.ticket.is_some() {
            return true;
        }
        match &self.application {
            None => true,
            Some(selected) => {
                let ids: Vec<String> = self.applications.iter().map(|app| app.id.clone()).collect();
                canvas.room_in_application(room, selected, &ids)
            }
        }
    }

    pub fn set_project(&mut self, project: Option<String>, name: String, cx: &mut Context<Self>) {
        self.project_name = name;
        if self.project == project {
            return;
        }
        self.project = project;
        self.page = None;
        self.selected = None;
        self.node = None;
        self.layouts.borrow_mut().clear();
        self.picked.clear();
        self.undo.clear();
        self.redo.clear();
        self.overlay = None;
        self.versions.clear();
        self.agent = None;
        self.ticket = None;
        self.fitted = false;
        self.error = None;
        self.load(cx);
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        let chats = self.agent.iter().chain(
            self.ticket
                .as_ref()
                .and_then(|ticket| ticket.agent.as_ref()),
        );
        for chat in chats {
            let source = chat.chat.read(cx).source().clone();
            source.update(cx, |source, cx| source.on_stream(message, cx));
        }
        if matches!(message, StreamMessage::Other(kind) if kind == "canvas") {
            self.load(cx);
            self.load_ticket(cx);
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if !self.reads.start() {
            return;
        }
        screen::fetch(
            &self.client,
            cx,
            move |client| client.get_json::<CanvasPage>(&format!("/api/canvas/{}", path(&project))),
            move |this, result, cx| {
                match result {
                    Ok(page) => this.show(page, cx),
                    Err(error) => this.error = Some(error.panel_message("canvas")),
                }
                if this.reads.finish() {
                    this.load(cx);
                }
            },
        );
    }

    fn show(&mut self, page: CanvasPage, cx: &mut Context<Self>) {
        let dragged = self.dragged_at();
        let conversation = page.links.conversation_id.clone();
        if *self.tokens != page.tokens {
            self.tokens = Rc::new(page.tokens.clone());
            self.layouts.borrow_mut().clear();
        }
        self.page = Some(page);
        // A draft is shown as if applied: its preview stands in for the canvas.
        if let Some(page) = self.page.as_mut() {
            if page.canvas.pending.as_ref().is_some_and(model::Pending::is_draft) {
                if let Some(preview) = page.preview.take() {
                    let pending = page.canvas.pending.take();
                    page.canvas = preview;
                    page.canvas.pending = pending;
                }
            }
        }
        self.keep_dragged(dragged);
        if self.selected_frame().is_none() {
            self.selected = None;
        }
        if self.selected_node().is_none() {
            self.node = None;
        }
        let ids: Vec<String> = self
            .canvas()
            .map(|c| c.frames.iter().map(|f| f.id.clone()).collect())
            .unwrap_or_default();
        self.picked.retain(|id| ids.contains(id));
        self.error = None;
        self.sync_fields(cx);
        self.load_images(cx);
        if let Some(id) = conversation {
            self.open_agent(id, cx);
        }
        self.reopen_listed(cx);
    }

    /// Image frames' and design images' pictures, read once per source.
    pub(crate) fn load_images(&mut self, cx: &mut Context<Self>) {
        let ticket = self
            .ticket
            .as_ref()
            .and_then(|ticket| ticket.page.as_ref())
            .map(|page| &page.canvas);
        let wanted: Vec<String> = self
            .canvas()
            .into_iter()
            .chain(ticket)
            .flat_map(|canvas| {
                canvas
                    .frames
                    .iter()
                    .flat_map(|frame| {
                        let own = (frame.kind == "image" && !frame.image.is_empty())
                            .then(|| frame.image.clone());
                        let designed = frame
                            .design
                            .as_ref()
                            .map(|design| design.root.images())
                            .unwrap_or_default();
                        own.into_iter().chain(designed)
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        for url in wanted {
            if self.images.contains_key(&url) {
                continue;
            }
            let Some(source) = image_source(&url) else {
                self.images.insert(
                    url,
                    Picture::Failed("The image link is not supported.".into()),
                );
                continue;
            };
            self.images.insert(url.clone(), Picture::Loading);
            screen::fetch(
                &self.client,
                cx,
                move |client| client.image_bytes(&source),
                move |this, result, _| {
                    let picture = match result {
                        Ok(bytes) => images::decode(bytes),
                        Err(error) => Picture::Failed(error.message().into()),
                    };
                    this.images.insert(url, picture);
                },
            );
        }
    }

    /// The inspector's fields show the selection.
    fn sync_fields(&mut self, cx: &mut Context<Self>) {
        let (label, x, y, note) = match self.selected_frame() {
            Some(frame) => (
                frame.text(self.layer).to_owned(),
                format!("{}", frame.x.round()),
                format!("{}", frame.y.round()),
                frame.note.clone(),
            ),
            None => Default::default(),
        };
        let set = |input: &Entity<TextInput>, text: String, cx: &mut Context<Self>| {
            input.update(cx, |input, cx| {
                if input.text() != text {
                    input.set_text(text, cx);
                }
            });
        };
        set(&self.fields.label, label, cx);
        set(&self.fields.x, x, cx);
        set(&self.fields.y, y, cx);
        set(&self.fields.note, note, cx);
        let values: Vec<(&'static str, String)> = match self.selected_node() {
            Some((_, node)) => self
                .prop_fields
                .keys()
                .map(|key| (*key, design::field_text(node, key)))
                .collect(),
            None => self
                .prop_fields
                .keys()
                .map(|key| (*key, String::new()))
                .collect(),
        };
        for (key, text) in values {
            if let Some(input) = self.prop_fields.get(key).cloned() {
                set(&input, text, cx);
            }
        }
    }

    /* Writes ----------------------------------------------------------------- */

    /// Send one batch of operations as the user's edit; it becomes undoable.
    fn edit(&mut self, ops: Vec<Value>, title: Option<String>, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let before = self.canvas().map_or(0, |canvas| canvas.revision);
        // Element edits join the user's draft, and so does everything after
        // them until it is committed or discarded.
        let draft = self.draft().is_some() || model::edits_elements(&ops);
        let body = model::ops_body(ops, title.as_deref(), draft);
        self.write(
            move |client| {
                client.send_json("POST", &format!("/api/canvas/{}/ops", path(&project)), body)
            },
            move |this, canvas, _| {
                if draft {
                    return;
                }
                this.undo.push(Step {
                    before,
                    after: canvas.revision,
                    title: title.unwrap_or_else(|| "Edited the canvas".to_owned()),
                });
                this.redo.clear();
            },
            cx,
        );
    }

    /// One write at a time. The answer's canvas replaces the shown one at
    /// once; the stream hint that follows re-reads the rest of the page.
    fn write(
        &mut self,
        request: impl FnOnce(ApiClient) -> ApiResult<Value> + Send + 'static,
        done: impl FnOnce(&mut Self, &Canvas, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        screen::fetch(&self.client, cx, request, move |this, result, cx| {
            this.busy = false;
            match result.map(|value| serde_json::from_value::<Canvas>(value["canvas"].clone())) {
                Ok(Ok(canvas)) => {
                    this.error = None;
                    done(this, &canvas, cx);
                    let drafting = canvas.pending.as_ref().is_some_and(model::Pending::is_draft);
                    // A draft's canvas is the preview the next read brings.
                    if let Some(page) = this.page.as_mut().filter(|_| !drafting) {
                        let stamps: HashMap<String, String> = page
                            .canvas
                            .rooms
                            .iter()
                            .map(|room| (room.id.clone(), room.stamp.clone()))
                            .collect();
                        page.canvas = canvas;
                        for room in page.canvas.rooms.iter_mut() {
                            room.stamp = stamps.get(&room.id).cloned().unwrap_or_default();
                        }
                    }
                    this.sync_fields(cx);
                }
                Ok(Err(error)) => this.error = Some(error.to_string()),
                Err(error) => {
                    let message = error.message();
                    this.error = Some(if message.contains("Refresh the proposal") {
                        STALE.to_owned()
                    } else {
                        message
                    });
                }
            }
            this.load(cx);
        });
    }

    fn restore(
        &mut self,
        revision: u64,
        title: String,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, u64) + 'static,
    ) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let body = json!({ "revision": revision, "title": title });
        self.write(
            move |client| {
                client.send_json(
                    "POST",
                    &format!("/api/canvas/{}/restore", path(&project)),
                    body,
                )
            },
            move |this, canvas, _| then(this, canvas.revision),
            cx,
        );
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.draft().is_some() {
            return;
        }
        let Some(step) = self.undo.pop() else {
            return;
        };
        let title = format!("Undid: {}", step.title);
        self.restore(step.before, title, cx, move |this, _| this.redo.push(step));
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        if self.draft().is_some() {
            return;
        }
        let Some(step) = self.redo.pop() else {
            return;
        };
        let title = format!("Redid: {}", step.title);
        self.restore(step.after, title, cx, move |this, _| this.undo.push(step));
    }

    /// Apply, refresh or dismiss the agent's pending change.
    fn decide(&mut self, decision: &'static str, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        self.write(
            move |client| {
                client.send_json(
                    "POST",
                    &format!("/api/canvas/{}/pending/{decision}", path(&project)),
                    json!({}),
                )
            },
            move |this, _, _| {
                if decision == "refresh" {
                    this.overlay = Some(Overlay::Compare);
                } else if matches!(this.overlay, Some(Overlay::Compare)) {
                    this.overlay = None;
                }
            },
            cx,
        );
    }

    /* Edits from the inspector and the toolbar ----------------------------------- */

    fn apply_label(&mut self, cx: &mut Context<Self>) {
        let text = self.fields.label.read(cx).text().trim().to_owned();
        let Some(frame) = self.selected_frame() else {
            return;
        };
        if text.is_empty() || frame.text(self.layer) == text {
            return;
        }
        let ops = vec![model::set_text(&frame.id, self.layer, &text)];
        let title = format!(
            "Edited {} on {}",
            self.layer.label().to_lowercase(),
            frame.name
        );
        self.edit(ops, Some(title), cx);
    }

    fn apply_position(&mut self, cx: &mut Context<Self>) {
        let parse = |input: &Entity<TextInput>, cx: &Context<Self>| {
            input.read(cx).text().trim().parse::<f64>().ok()
        };
        let (Some(x), Some(y)) = (parse(&self.fields.x, cx), parse(&self.fields.y, cx)) else {
            self.error = Some("X and Y are numbers.".to_owned());
            cx.notify();
            return;
        };
        let Some(frame) = self.selected_frame() else {
            return;
        };
        let ops = vec![model::move_to(&frame.id, x, y)];
        let title = format!("Moved {}", frame.name);
        self.edit(ops, Some(title), cx);
    }

    fn apply_note(&mut self, cx: &mut Context<Self>) {
        let note = self.fields.note.read(cx).text().trim().to_owned();
        let Some(frame) = self.selected_frame() else {
            return;
        };
        if frame.note == note {
            return;
        }
        let ops = vec![model::set_note(&frame.id, &note)];
        let title = if note.is_empty() {
            "Removed annotation"
        } else {
            "Updated annotation"
        };
        self.edit(ops, Some(title.to_owned()), cx);
    }

    fn link_selected(&mut self, to: Option<String>, cx: &mut Context<Self>) {
        let Some(frame) = self.selected_frame() else {
            return;
        };
        let ops = vec![model::link(&frame.id, to.as_deref())];
        self.edit(ops, Some("Updated action destination".to_owned()), cx);
    }

    fn set_style(&mut self, local: bool, cx: &mut Context<Self>) {
        let Some(frame) = self.selected_frame() else {
            return;
        };
        let ops = vec![model::set_style(&frame.id, local)];
        let title = format!("Updated pattern on {}", frame.name);
        self.edit(ops, Some(title), cx);
    }

    /// ＋ Frame: after the selection's room's last frame, else into the first
    /// room, else into a new room.
    fn add_frame(&mut self, cx: &mut Context<Self>) {
        let room = self
            .selected_frame()
            .map(|frame| frame.room.clone())
            .or_else(|| self.canvas()?.rooms.first().map(|room| room.id.clone()));
        let (ops, title) = match room {
            Some(room) => {
                let name = self
                    .canvas()
                    .and_then(|c| c.room(&room))
                    .map(|r| r.title.clone())
                    .unwrap_or_default();
                (
                    vec![model::add_frame(&room)],
                    format!("Added frame to {name}"),
                )
            }
            None => {
                let id = format!("room_{}", unique());
                let mut room = model::add_room("Untitled flow");
                room["id"] = json!(id);
                (vec![room, model::add_frame(&id)], "Added a room".to_owned())
            }
        };
        self.inspector = InspectorTab::Inspect;
        self.fitted = false;
        self.edit(ops, Some(title), cx);
    }

    fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let Some(frame) = self.selected_frame() else {
            return;
        };
        let ops = vec![model::remove_frame(&frame.id)];
        let title = format!("Removed {}", frame.name);
        self.selected = None;
        self.edit(ops, Some(title), cx);
    }

    fn make_current(&mut self, room: String, cx: &mut Context<Self>) {
        let title = self.room_title(&room);
        self.overlay = None;
        self.edit(
            vec![model::make_current(&room)],
            Some(format!("Made {title} current")),
            cx,
        );
    }

    fn merge_room(&mut self, room: String, cx: &mut Context<Self>) {
        let title = self.room_title(&room);
        self.overlay = None;
        self.fitted = false;
        self.edit(
            vec![model::merge(&room)],
            Some(format!("Added {title} to the app")),
            cx,
        );
    }

    fn combine_picked(&mut self, cx: &mut Context<Self>) {
        let name = self.fields.combine.read(cx).text().trim().to_owned();
        if self.picked.is_empty() {
            return;
        }
        let name = if name.is_empty() {
            "Combined direction".to_owned()
        } else {
            name
        };
        let ops = vec![model::combine(&self.picked, &name)];
        self.picked.clear();
        self.fields.combine.update(cx, |input, cx| input.clear(cx));
        self.fitted = false;
        self.edit(ops, Some(format!("Combined frames into {name}")), cx);
    }

    fn room_title(&self, room: &str) -> String {
        self.canvas()
            .and_then(|canvas| canvas.room(room))
            .map(|room| format!("{} · {}", room.stamp, room.title))
            .unwrap_or_default()
    }

    /* Selection --------------------------------------------------------------- */

    fn select(&mut self, id: String, pick: Option<Pick>, extend: bool, cx: &mut Context<Self>) {
        if extend {
            if let Some(ix) = self.picked.iter().position(|picked| *picked == id) {
                self.picked.remove(ix);
            } else {
                self.picked.push(id.clone());
            }
            cx.notify();
            return;
        }
        if self.selected.as_deref() != Some(id.as_str()) {
            self.node = None;
        }
        self.selected = Some(id);
        match pick {
            Some(Pick::Layer(layer)) => self.layer = layer,
            Some(Pick::Node(node)) => self.node = Some(node),
            None => {}
        }
        self.inspector = InspectorTab::Inspect;
        self.sync_fields(cx);
        cx.notify();
    }

    /// Select a frame and bring it to the middle of the canvas.
    fn locate(&mut self, id: String, cx: &mut Context<Self>) {
        self.overlay = None;
        if let Some(frame) = self.canvas().and_then(|canvas| canvas.frame(&id)) {
            let (w, h) = self.view_size();
            self.viewport = self.viewport.centred_on(
                frame.x + model::FRAME_W / 2.,
                frame.y + frame.height() / 2.,
                w,
                h,
            );
        }
        self.select(id, None, false, cx);
    }

    fn set_layer(&mut self, layer: Layer, window: &mut Window, cx: &mut Context<Self>) {
        self.layer = layer;
        self.sync_fields(cx);
        self.fields.label.read(cx).focus_handle(cx).focus(window);
        cx.notify();
    }

    fn set_tab(&mut self, tab: CanvasTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        self.show_transcript(cx);
        if tab == CanvasTab::Agent {
            // An open design ticket's tab is its sub-agent's conversation.
            match (&self.ticket, &self.agent) {
                (Some(ticket), _) => {
                    if let Some(agent) = &ticket.agent {
                        agent.chat.read(cx).focus_composer(window, cx);
                    }
                }
                (None, Some(agent)) => agent.chat.read(cx).focus_composer(window, cx),
                (None, None) => self.ensure_agent(cx),
            }
        }
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    /// The Agent tab shows the whole conversation; the Canvas tab just its
    /// composer, under the canvas. The same holds for an open design
    /// ticket's sub-agent.
    fn show_transcript(&self, cx: &mut Context<Self>) {
        let ticket = self.ticket.as_ref().and_then(|ticket| ticket.agent.as_ref());
        for agent in self.agent.iter().chain(ticket) {
            let transcript = match self.tab {
                CanvasTab::Agent => Transcript::Full,
                CanvasTab::Canvas => Transcript::Hidden,
            };
            agent
                .chat
                .update(cx, |chat, cx| chat.set_transcript(transcript, cx));
        }
    }

    fn set_inspector(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector = tab;
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    fn set_repr(&mut self, repr: Representation, cx: &mut Context<Self>) {
        self.repr = repr;
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    /* Viewport ---------------------------------------------------------------- */

    fn view_size(&self) -> (f64, f64) {
        self.bounds
            .get()
            .map(|bounds| {
                (
                    f32::from(bounds.size.width) as f64,
                    f32::from(bounds.size.height) as f64,
                )
            })
            .unwrap_or((900., 600.))
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        let (w, h) = self.view_size();
        let content = self
            .board_canvas()
            .and_then(Canvas::bounds)
            .unwrap_or(Rect::new(0., 0., w, h));
        self.fit_to(content, cx);
    }

    /// Show `content` (world points) whole on the board.
    fn fit_to(&mut self, content: Rect, cx: &mut Context<Self>) {
        let (w, h) = self.view_size();
        self.viewport = Viewport::fit(content, w, h - 30., 18., ZoomRange { max: 1.28, ..ZOOM });
        self.viewport.pan.1 -= 4.;
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f64, anchor: Option<(f64, f64)>, cx: &mut Context<Self>) {
        let (w, h) = self.view_size();
        let anchor = anchor.unwrap_or((w / 2., h / 2.));
        self.viewport
            .zoom_at(self.viewport.zoom * factor, anchor, ZOOM);
        cx.notify();
    }

    /* The design agent ------------------------------------------------------ */

    /// Open the canvas's agent conversation, starting it the first time.
    fn ensure_agent(&mut self, cx: &mut Context<Self>) {
        if self.agent.is_some() {
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.starting_agent {
            return;
        }
        self.starting_agent = true;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                client.send_json(
                    "POST",
                    &format!("/api/canvas/{}/agent", path(&project)),
                    json!({}),
                )
            },
            |this, result, cx| {
                this.starting_agent = false;
                match result {
                    Ok(value) => {
                        if let Some(id) = value["conversationId"].as_str() {
                            this.open_agent(id.to_owned(), cx);
                        }
                    }
                    Err(error) => {
                        this.agent_request = None;
                        this.error = Some(error.message());
                    }
                }
            },
        );
    }

    fn open_agent(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        if self
            .agent
            .as_ref()
            .is_some_and(|agent| agent.conversation_id == conversation_id)
        {
            return;
        }
        let Some(agent) = self.agent_chat(conversation_id, "Design canvas", None, cx) else {
            return;
        };
        if let Some(text) = self.agent_request.take() {
            agent.chat.update(cx, |chat, cx| chat.send_text(text, cx));
        }
        self.agent = Some(agent);
        self.show_transcript(cx);
        cx.notify();
    }

    /// A design agent's chat over its canvas-kind conversation: the
    /// project's canvas agent, or a design ticket's sub-agent.
    fn agent_chat(
        &self,
        conversation_id: String,
        title: &str,
        placeholder: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Option<AgentChat> {
        let project = self.project.clone()?;
        let conversation = PlanningConversation {
            id: conversation_id.clone(),
            project_id: project,
            title: title.to_owned(),
            kind: "canvas".to_owned(),
            ..Default::default()
        };
        let mut backend = PlanningBackend::new(conversation).working(tickets::WORKING);
        if let Some(text) = placeholder {
            backend = backend.placeholder(text);
        }
        let backend = Arc::new(backend);
        let client = self.client.clone();
        let source = cx.new(|cx| ApiChatSource::new(client, backend, cx));
        let observe = cx.observe(&source, |_, _, cx| cx.notify());
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        Some(AgentChat {
            conversation_id,
            chat,
            _observe: observe,
        })
    }

    /// The first pass: ask the design agent to map the app as it is into the app room.
    fn discover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(CanvasTab::Agent, window, cx);
        self.ask_agent(model::DISCOVER_REQUEST.to_owned(), cx);
    }

    /// The temporary "Redo discovery": remove the app room as the user's own
    /// edit (proposal rooms stay), then ask the agent to map the app again.
    fn redo_discovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        self.set_tab(CanvasTab::Agent, window, cx);
        let Some(app) = self.canvas().and_then(|canvas| canvas.app_room()).map(|room| room.id.clone())
        else {
            self.ask_agent(model::redo_discovery_request(), cx);
            return;
        };
        let before = self.canvas().map_or(0, |canvas| canvas.revision);
        let body = model::ops_body(
            vec![model::remove_room(&app)],
            Some(model::REDO_DISCOVERY_TITLE),
            false,
        );
        self.selected = None;
        self.write(
            move |client| {
                client.send_json("POST", &format!("/api/canvas/{}/ops", path(&project)), body)
            },
            move |this, canvas, cx| {
                this.undo.push(Step {
                    before,
                    after: canvas.revision,
                    title: model::REDO_DISCOVERY_TITLE.to_owned(),
                });
                this.redo.clear();
                this.ask_agent(model::redo_discovery_request(), cx);
            },
            cx,
        );
    }

    /// Send a request to the design agent, opening its conversation first when needed.
    fn ask_agent(&mut self, text: String, cx: &mut Context<Self>) {
        match &self.agent {
            Some(agent) => agent.chat.update(cx, |chat, cx| chat.send_text(text, cx)),
            None => {
                self.agent_request = Some(text);
                self.ensure_agent(cx);
            }
        }
    }

    /// Fetch a version for the history comparison, once.
    fn load_version(&mut self, revision: u64, cx: &mut Context<Self>) {
        if self.versions.contains_key(&revision) {
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        self.versions.insert(revision, None);
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                client.get_json::<VersionPage>(&format!(
                    "/api/canvas/{}/versions/{revision}",
                    path(&project)
                ))
            },
            move |this, result, _| match result {
                Ok(page) => {
                    this.versions.insert(revision, Some(page.version));
                }
                Err(error) => {
                    this.versions.remove(&revision);
                    this.error = Some(error.message());
                }
            },
        );
    }
}

/// A short id for a room made on this computer.
fn unique() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    format!("{nanos:x}")
}
