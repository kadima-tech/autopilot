//! The workflow canvas: pan, zoom, select, move, connect, delete, the
//! right-click menu and the inspector. The graph is the project's stored
//! workflow. A project that has not saved one is drawn as the default
//! workflow, and each edit saves it. The rules live in
//! `autopilot_shared::projects::workflow_editor`; this file only draws them.

use autopilot_kit::screen;
use autopilot_plugin::Workspace;
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::harness::{HarnessSelection, PickerContext, PickerSpec};
use autopilot_shared::layout::{InstalledPlugin, WorkspaceConfig};
use autopilot_shared::present::now_seconds;
use autopilot_shared::projects::node_harness;
use autopilot_shared::projects::workflow::default_project_workflow;
use autopilot_shared::projects::workflow::ProjectWorkflowSource;
use autopilot_shared::projects::workflow_editor::{
    container_offers, node_rect, out_port, port_curve, ActionChoice, CanvasNode, ContainerOffer, EdgePart, EdgePath, Hit,
    LinkDetails, MenuAction, MenuTarget, NodeDetails, NodeOption, NodeOptionKind, NodeRole, Selection, WorkflowCanvas,
    NODE_H, NODE_W,
};
use autopilot_shared::viewport::{wheel_zoom, Viewport, ZoomRange};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::harness_picker;
use autopilot_ui::{hint_text, section_title, Button, Chip, HarnessPicker};
use gpui::{
    canvas, div, point, prelude::*, px, AnyElement, Bounds, ClickEvent, Context, FocusHandle, Focusable, FontWeight,
    Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    ScrollDelta, ScrollWheelEvent, SharedString, Window,
};
use serde_json::{json, Value};
use std::cell::Cell;
use std::rc::Rc;

const ZOOM: ZoomRange = ZoomRange { min: 0.35, max: 2.0 };
const DRAG_SLOP: f64 = 4.;
const INSPECTOR_W: f32 = 272.;
const DEFAULT_NOTE: &str = "Showing the default workflow. Edits are saved on this project.";
const ARROW: f32 = 7.;
const DASH: f32 = 6.;

#[derive(Clone)]
enum Drag {
    Pan { from_x: f64, from_y: f64, pan: (f64, f64) },
    Move { id: String, from_x: f64, from_y: f64, origin_x: f64, origin_y: f64, moved: bool },
    Connect { from: String, x: f64, y: f64 },
}

#[derive(Clone)]
struct OpenMenu {
    local_x: f64,
    local_y: f64,
    world_x: f64,
    world_y: f64,
    target: MenuTarget,
    /// The Add node list is open.
    catalog: bool,
    /// The node a line was dragged from, when the menu opened where it was dropped.
    from: Option<String>,
}

/// The data a capture draws instead of a project's: installed plugins (the
/// nodes it can offer), a stored workflow, and the project whose harness
/// settings the inspector reads. Empty is the default workflow on no project.
#[derive(Clone, Debug, Default)]
pub struct PreviewFixture {
    pub plugins: Vec<InstalledPlugin>,
    pub workflow: Option<autopilot_shared::projects::workflow::ProjectWorkflow>,
    pub project: Option<Project>,
}

/// What a capture shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PreviewState {
    #[default]
    Plain,
    Menu,
    /// A line dropped on empty canvas from this node.
    Dropped(String),
    Node(String),
    /// The first link out of `from`.
    Link(String),
}

pub struct WorkflowScreen {
    client: Option<ApiClient>,
    project_id: Option<String>,
    project_name: String,
    /// The project in scope, for its harness policy and worker default.
    project: Option<Project>,
    offers: Vec<ContainerOffer>,
    canvas: WorkflowCanvas,
    loading: bool,
    /// The project's workflow was read; until then the canvas is a stand-in and nothing is saved.
    loaded: bool,
    saving: bool,
    /// Bumped when the project changes or an edit is saved, so a late answer is dropped.
    generation: u64,
    viewport: Viewport,
    fitted: bool,
    status: String,
    drag: Option<Drag>,
    menu: Option<OpenMenu>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
}

impl WorkflowScreen {
    pub fn open(client: ApiClient, cx: &mut Context<Self>) -> Self {
        Self::from_canvas(Some(client), WorkflowCanvas::showing(default_project_workflow().clone(), Vec::new()), cx)
    }

    /// The fixture's workflow (else the default), for a capture. Nothing is saved.
    pub fn preview(state: PreviewState, fixture: PreviewFixture, cx: &mut Context<Self>) -> Self {
        let mut plugins = WorkspaceConfig::default().plugins;
        plugins.extend(fixture.plugins);
        let offers = container_offers(&plugins);
        let workflow = fixture.workflow.unwrap_or_else(|| default_project_workflow().clone());
        let mut screen = Self::from_canvas(None, WorkflowCanvas::showing(workflow, offers.clone()), cx);
        screen.offers = offers;
        screen.project_name = fixture.project.as_ref().map(|project| project.name.clone()).unwrap_or_default();
        screen.project = fixture.project;
        let menu = |target, catalog, from| OpenMenu { local_x: 36., local_y: 36., world_x: 0., world_y: 0., target, catalog, from };
        match state {
            PreviewState::Plain => {}
            PreviewState::Menu => screen.menu = Some(menu(MenuTarget::Canvas, true, None)),
            PreviewState::Dropped(from) => {
                let at = screen.canvas.node(&from).map(|node| (node.x + NODE_W + 120., node.y)).unwrap_or((0., 0.));
                screen.menu = Some(OpenMenu { world_x: at.0, world_y: at.1, ..menu(MenuTarget::Canvas, true, Some(from)) });
            }
            PreviewState::Node(id) => screen.canvas.select_node(Some(id)),
            PreviewState::Link(from) => {
                if let Some(edge) = screen.canvas.edges().iter().find(|edge| edge.from == from) {
                    let link = edge.link;
                    screen.canvas.select(Some(Selection::Edge(link, EdgePart::Action)));
                }
            }
        }
        screen
    }

    fn from_canvas(client: Option<ApiClient>, canvas: WorkflowCanvas, cx: &mut Context<Self>) -> Self {
        Self {
            client,
            project_id: None,
            project_name: String::new(),
            project: None,
            offers: Vec::new(),
            canvas,
            loading: false,
            loaded: false,
            saving: false,
            generation: 0,
            viewport: Viewport::default(),
            fitted: false,
            status: DEFAULT_NOTE.to_owned(),
            drag: None,
            menu: None,
            bounds: Rc::default(),
            focus: cx.focus_handle(),
        }
    }

    pub fn set_project(&mut self, id: Option<String>, project: Option<Project>, offers: Vec<ContainerOffer>, cx: &mut Context<Self>) {
        let same = self.project_id == id;
        self.project_name = project.as_ref().map(|project| project.name.clone()).unwrap_or_default();
        self.project = project;
        self.offers = offers.clone();
        if same {
            self.canvas.set_offers(offers);
            cx.notify();
            return;
        }
        self.project_id = id;
        self.loaded = false;
        self.fitted = false;
        self.menu = None;
        self.drag = None;
        self.generation += 1;
        if self.project_id.is_some() {
            self.load(cx);
        } else {
            self.loading = false;
            self.canvas = WorkflowCanvas::showing(default_project_workflow().clone(), offers);
            self.status = "Open a project to save edits to this workflow.".into();
            cx.notify();
        }
    }

    /// A `projects` hint. Skipped while a read or a save is in flight, or while a card is being dragged.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.saving || self.drag.is_some() || self.project_id.is_none() {
            return;
        }
        self.generation += 1;
        self.load(cx);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let Some(id) = self.project_id.clone() else { return };
        let generation = self.generation;
        self.loading = true;
        screen::fetch(
            &client,
            cx,
            move |client| client.project_workflow(&id),
            move |this, result, _| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(view) => {
                        this.loaded = true;
                        let note = match view.source {
                            ProjectWorkflowSource::Default => DEFAULT_NOTE,
                            ProjectWorkflowSource::Saved => "Saved workflow.",
                        };
                        let selection = this.canvas.selection().cloned();
                        this.canvas = WorkflowCanvas::from_view(&view, this.offers.clone());
                        this.canvas.select(selection);
                        this.status = note.into();
                    }
                    // A default shown here would be saved over the project's workflow on the next edit.
                    Err(error) if this.loaded => this.status = format!("Could not refresh the workflow: {error}"),
                    Err(error) => {
                        this.canvas = WorkflowCanvas::showing(default_project_workflow().clone(), this.offers.clone());
                        this.status = format!("Could not load this project's workflow: {error}. Nothing is saved until it loads.");
                    }
                }
            },
        );
    }

    /// Edits wait for the project's workflow: while it loads, and after a load that failed.
    fn locked(&self) -> bool {
        self.loading || (self.project_id.is_some() && !self.loaded)
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let Some(client) = self.client.clone() else {
            self.status = "Preview of the default workflow.".into();
            return;
        };
        let Some(id) = self.project_id.clone() else {
            self.status = "Open a project to save this workflow.".into();
            return;
        };
        let workflow = self.canvas.workflow().clone();
        self.saving = true;
        self.status = "Saving…".into();
        screen::fetch(
            &client,
            cx,
            move |client| client.save_project_workflow(&id, &workflow),
            move |this, result, _| {
                if this.generation != generation {
                    return;
                }
                this.saving = false;
                match result {
                    Ok(view) => {
                        let selection = this.canvas.selection().cloned();
                        this.canvas = WorkflowCanvas::from_view(&view, this.offers.clone());
                        this.canvas.select(selection);
                        this.status = "Saved".into();
                    }
                    Err(error) => this.status = error.to_string(),
                }
            },
        );
    }

    /// Save after an edit, or show why it was refused.
    fn settle<T>(&mut self, result: Result<T, autopilot_shared::projects::workflow_editor::EditError>, cx: &mut Context<Self>) {
        match result {
            Ok(_) => self.commit(cx),
            Err(error) => self.status = error.message(),
        }
        cx.notify();
    }

    fn view_size(&self) -> (f64, f64) {
        self.bounds
            .get()
            .map(|bounds| (f32::from(bounds.size.width) as f64, f32::from(bounds.size.height) as f64))
            .unwrap_or((800., 480.))
    }

    fn maybe_fit(&mut self) {
        if self.fitted {
            return;
        }
        let Some(bounds) = self.bounds.get() else {
            return;
        };
        let width = f32::from(bounds.size.width) as f64;
        let height = f32::from(bounds.size.height) as f64;
        if width < 40. || height < 40. {
            return;
        }
        self.viewport = Viewport::fit(self.canvas.content_bounds().inflate(32.), width, height, 28., ZOOM);
        self.fitted = true;
    }

    fn local(&self, position: Point<Pixels>) -> Option<(f64, f64)> {
        let origin = self.bounds.get()?.origin;
        Some((f32::from(position.x - origin.x) as f64, f32::from(position.y - origin.y) as f64))
    }

    fn pointer_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        window.focus(&self.focus);
        self.menu = None;
        let Some(local) = self.local(event.position) else {
            return;
        };
        let world = self.viewport.to_world(local.0, local.1);
        match self.canvas.hit(world.0, world.1) {
            Hit::OutPort(index) => {
                let id = self.canvas.nodes()[index].id.clone();
                self.canvas.select_node(Some(id.clone()));
                self.drag = Some(Drag::Connect { from: id, x: world.0, y: world.1 });
            }
            Hit::Node(index) => {
                let (id, x, y) = {
                    let node = &self.canvas.nodes()[index];
                    (node.id.clone(), node.x, node.y)
                };
                self.canvas.select_node(Some(id.clone()));
                self.drag = Some(Drag::Move { id, from_x: local.0, from_y: local.1, origin_x: x, origin_y: y, moved: false });
            }
            Hit::Edge(link, part) => self.canvas.select(Some(Selection::Edge(link, part))),
            Hit::Canvas => {
                self.canvas.select(None);
                self.drag = Some(Drag::Pan { from_x: local.0, from_y: local.1, pan: self.viewport.pan });
            }
        }
        cx.notify();
    }

    fn pointer_right(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        cx.stop_propagation();
        window.focus(&self.focus);
        let Some(local) = self.local(event.position) else {
            return;
        };
        let world = self.viewport.to_world(local.0, local.1);
        let target = self.canvas.target_at(self.canvas.hit(world.0, world.1));
        self.canvas.select(match &target {
            MenuTarget::Canvas => None,
            MenuTarget::Node(id) => Some(Selection::Node(id.clone())),
            MenuTarget::Edge(link, part) => Some(Selection::Edge(*link, *part)),
        });
        self.drag = None;
        self.open_menu(local, world, target, None);
        cx.notify();
    }

    fn open_menu(&mut self, local: (f64, f64), world: (f64, f64), target: MenuTarget, from: Option<String>) {
        let catalog = from.is_some();
        self.menu = Some(OpenMenu { local_x: local.0, local_y: local.1, world_x: world.0, world_y: world.1, target, catalog, from });
    }

    fn pointer_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(local) = self.local(event.position) else {
            return;
        };
        let world = self.viewport.to_world(local.0, local.1);
        let Some(drag) = self.drag.clone() else {
            return;
        };
        match drag {
            Drag::Pan { from_x, from_y, pan } => {
                self.viewport.pan = (pan.0 + local.0 - from_x, pan.1 + local.1 - from_y);
            }
            Drag::Move { id, from_x, from_y, origin_x, origin_y, .. } => {
                let zoom = self.viewport.zoom.max(f64::EPSILON);
                let dx = (local.0 - from_x) / zoom;
                let dy = (local.1 - from_y) / zoom;
                let moved = dx * dx + dy * dy > DRAG_SLOP * DRAG_SLOP;
                if let Some(Drag::Move { moved: flag, .. }) = self.drag.as_mut() {
                    *flag = moved;
                }
                self.canvas.move_node(&id, origin_x + dx, origin_y + dy);
            }
            Drag::Connect { .. } => {
                if let Some(Drag::Connect { x, y, .. }) = self.drag.as_mut() {
                    *x = world.0;
                    *y = world.1;
                }
            }
        }
        cx.notify();
    }

    fn pointer_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let local = self.local(event.position);
        let Some(drag) = self.drag.take() else {
            return;
        };
        match drag {
            Drag::Move { moved: true, .. } => {
                self.commit(cx);
                cx.notify();
            }
            Drag::Move { moved: false, id, origin_x, origin_y, .. } => {
                self.canvas.move_node(&id, origin_x, origin_y);
                cx.notify();
            }
            Drag::Connect { from, .. } => {
                let Some(local) = local else { return };
                let world = self.viewport.to_world(local.0, local.1);
                match self.canvas.id_at(self.canvas.hit(world.0, world.1)).map(str::to_owned) {
                    // Back on the node it left: a loop when the node can make one, otherwise nothing.
                    Some(to) if to == from && !self.canvas.can_loop(&from) => {}
                    Some(to) => {
                        let result = self.canvas.connect(&from, &to);
                        self.settle(result, cx);
                    }
                    // Released on empty canvas: choose a node to create there, connected to this line.
                    None => self.open_menu(local, world, MenuTarget::Canvas, Some(from)),
                }
                cx.notify();
            }
            Drag::Pan { .. } => {}
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "backspace" | "delete" if !self.locked() => {
                cx.stop_propagation();
                let result = self.canvas.delete_selection();
                if let Ok(false) = result {
                    return;
                }
                self.settle(result, cx);
            }
            "escape" => {
                self.menu = None;
                self.canvas.select(None);
                cx.notify();
            }
            _ => {}
        }
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let factor = match event.delta {
            ScrollDelta::Pixels(delta) => wheel_zoom(f32::from(delta.y) as f64, 0.),
            ScrollDelta::Lines(delta) => wheel_zoom(0., delta.y as f64),
        };
        let Some(local) = self.local(event.position) else {
            return;
        };
        self.viewport.zoom_at(self.viewport.zoom * factor, local, ZOOM);
        cx.notify();
    }

    fn zoom_step(&mut self, delta: f64, cx: &mut Context<Self>) {
        let (width, height) = self.view_size();
        self.viewport.zoom_at(self.viewport.zoom + delta, (width / 2., height / 2.), ZOOM);
        cx.notify();
    }

    fn pan_step(&mut self, dx: f64, dy: f64, cx: &mut Context<Self>) {
        self.viewport.pan_by(dx, dy);
        cx.notify();
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        self.fitted = false;
        self.maybe_fit();
        self.fitted = true;
        cx.notify();
    }

    fn choose_action(&mut self, action: MenuAction, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        let Some(menu) = self.menu.clone() else { return };
        match action {
            MenuAction::Add => {
                if let Some(menu) = self.menu.as_mut() {
                    menu.catalog = true;
                }
            }
            MenuAction::Edit => {
                self.menu = None;
                self.canvas.select(match menu.target {
                    MenuTarget::Canvas => None,
                    MenuTarget::Node(id) => Some(Selection::Node(id)),
                    MenuTarget::Edge(link, part) => Some(Selection::Edge(link, part)),
                });
            }
            MenuAction::Delete => {
                self.menu = None;
                let result = self.canvas.delete(&menu.target);
                self.settle(result, cx);
            }
            MenuAction::Layout | MenuAction::Duplicate => {
                self.menu = None;
                self.status = "That action is not yet implemented.".into();
            }
        }
        cx.notify();
    }

    fn choose_catalog(&mut self, offer_id: String, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        let Some(menu) = self.menu.take() else { return };
        let result = self.canvas.add_node(&offer_id, (menu.world_x, menu.world_y), menu.from.as_deref());
        self.settle(result, cx);
    }

    fn set_action(&mut self, link: usize, event: String, cx: &mut Context<Self>) {
        let result = self.canvas.set_action(link, &event);
        self.settle(result, cx);
    }

    fn set_response(&mut self, link: usize, event: Option<String>, cx: &mut Context<Self>) {
        let result = self.canvas.set_response(link, event.as_deref());
        self.settle(result, cx);
    }

    fn set_report(&mut self, node: String, event: Option<String>, cx: &mut Context<Self>) {
        let result = self.canvas.set_report(&node, event.as_deref());
        self.settle(result, cx);
    }

    fn set_option(&mut self, node: String, option: String, value: Value, cx: &mut Context<Self>) {
        let result = self.canvas.set_option(&node, &option, value);
        self.settle(result, cx);
    }

    /// A picker context from the app-wide harness catalog and this project's
    /// policy in effect, as every other harness choice builds it.
    fn with_picker<T>(&self, cx: &gpui::App, f: impl FnOnce(&PickerContext) -> T) -> Option<T> {
        let catalog = harness_picker::catalog(cx)?;
        let catalog = catalog.read(cx);
        let policy = self.project.as_ref().map(Project::harness_policy).unwrap_or_default();
        let spec = PickerSpec::node_choice();
        let ctx = PickerContext { harnesses: catalog.harnesses(), runtimes: catalog.runtimes(), policy: &policy, spec: &spec, now: now_seconds() };
        Some(f(&ctx))
    }

    /// Change a plugin step's harness from its saved choice, and save it.
    fn pick_harness(&mut self, node: String, change: impl FnOnce(&mut HarnessSelection, &PickerContext), cx: &mut Context<Self>) {
        let saved = self.canvas.node_details(&node).and_then(|details| details.harness);
        let picked = self.with_picker(cx, |ctx| {
            let mut selection = node_harness::selection_for(saved.as_ref(), ctx);
            change(&mut selection, ctx);
            node_harness::node_harness(&selection, ctx)
        });
        match picked {
            Some(Ok(harness)) => {
                let result = self.canvas.set_harness(&node, harness);
                self.settle(result, cx);
            }
            Some(Err(error)) => {
                self.status = error;
                cx.notify();
            }
            None => {}
        }
    }

    fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let result = self.canvas.delete_selection();
        self.settle(result, cx);
    }
}

pub fn sync(screen: &mut WorkflowScreen, app: &Workspace, cx: &mut Context<WorkflowScreen>) {
    let id = app.scope.project_id().map(str::to_owned);
    screen.set_project(id, app.scope_project().cloned(), container_offers(&app.config.plugins), cx);
}

impl Focusable for WorkflowScreen {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for WorkflowScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.maybe_fit();
        let base = theme().base;
        let title = if self.project_name.is_empty() {
            "Workflow".to_owned()
        } else {
            format!("Workflow · {}", self.project_name)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(autopilot_ui::theme::UI_FONT)
            .text_size(text::body())
            .child(self.header(&title))
            .child(self.toolbar(cx))
            .child(self.stage(cx))
            .child(div().flex_none().px(px(16.)).pb(px(10.)).child(hint_text(self.status.clone())))
    }
}

impl WorkflowScreen {
    fn header(&self, title: &str) -> AnyElement {
        div()
            .flex_none()
            .px(px(16.))
            .pt(px(14.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().text_size(text::heading()).font_weight(FontWeight::SEMIBOLD).child(title.to_owned()))
            .child(hint_text(
                "The project lead is the entry. Each line carries an action the next node accepts; a dashed line is a response or a report coming back.",
            ))
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let zoom = format!("{}%", (self.viewport.zoom * 100.).round() as i32);
        div()
            .flex_none()
            .px(px(16.))
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .child(Button::new("workflow-zoom-out", "−").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.zoom_step(-0.1, cx)
            })))
            .child(hint_text(zoom))
            .child(Button::new("workflow-zoom-in", "+").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.zoom_step(0.1, cx)
            })))
            .child(Button::new("workflow-fit", "Fit").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.fit(cx))))
            .child(div().w(px(1.)).h(px(16.)).bg(color(base.line_soft)))
            .child(hint_text("Pan"))
            .child(Button::new("workflow-pan-left", "←").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.pan_step(48., 0., cx)
            })))
            .child(Button::new("workflow-pan-up", "↑").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.pan_step(0., 48., cx)
            })))
            .child(Button::new("workflow-pan-down", "↓").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.pan_step(0., -48., cx)
            })))
            .child(Button::new("workflow-pan-right", "→").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.pan_step(-48., 0., cx)
            })))
            .into_any_element()
    }

    fn stage(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let canvas = self.canvas(cx);
        let menu = self.menu_layer(cx);
        let inspector = self.inspector(cx);
        div()
            .flex_1()
            .min_h_0()
            .mx(px(12.))
            .mb(px(8.))
            .flex()
            .gap(px(8.))
            .child(div().relative().flex_1().min_w_0().h_full().child(canvas).children(menu))
            .children(inspector)
            .into_any_element()
    }

    fn canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let session = self.canvas.clone();
        let view = self.viewport;
        let selection = self.canvas.selection().cloned();
        let selected_node = self.canvas.selected().map(str::to_owned);
        let bounds_cell = self.bounds.clone();
        let mut lines: Vec<Line> = session
            .edge_paths()
            .into_iter()
            .map(|path| {
                let selected = selection == Some(Selection::Edge(path.link, path.part));
                Line::from_path(path, selected)
            })
            .collect();
        let pending = match (&self.drag, &self.menu) {
            (Some(Drag::Connect { from, x, y }), _) => Some((from.clone(), (*x, *y))),
            // A line dropped on empty canvas stays drawn while its node is chosen.
            (_, Some(OpenMenu { from: Some(from), world_x, world_y, .. })) => Some((from.clone(), (*world_x, *world_y))),
            _ => None,
        };
        if let Some((from, end)) = pending {
            if let Some(node) = session.node(&from) {
                lines.push(Line::provisional(port_curve(out_port(node), end)));
            }
        }
        let paint = lines.clone();
        let ground = canvas(
            move |bounds, _, _| bounds_cell.set(Some(bounds)),
            move |bounds, _, window, _| {
                let at = |(x, y): (f64, f64)| {
                    let (sx, sy) = view.to_screen(x, y);
                    point(bounds.origin.x + px(sx as f32), bounds.origin.y + px(sy as f32))
                };
                for line in &paint {
                    let points: Vec<Point<Pixels>> = line.points.iter().copied().map(at).collect();
                    let ink = line.ink();
                    let width = px(if line.selected { 2.4 } else if line.provisional { 1.2 } else { 1.6 });
                    if line.dashed {
                        paint_dashed(window, &points, width, ink);
                    } else {
                        let mut path = PathBuilder::stroke(width);
                        path.move_to(points[0]);
                        for point in &points[1..] {
                            path.line_to(*point);
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, ink);
                        }
                    }
                    if !line.provisional {
                        paint_arrow(window, &points, ink);
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let mut viewport = div()
            .id("workflow-canvas")
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.bg))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pointer_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::pointer_right))
            .on_mouse_move(cx.listener(Self::pointer_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::pointer_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::pointer_up))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .child(ground);

        if let Some((x, y)) = session.empty_trigger_lane() {
            viewport = viewport.child(lane_card(view, x, y));
        }
        for node in session.nodes() {
            viewport = viewport.child(node_card(node, view, selected_node.as_deref() == Some(node.id.as_str())));
        }
        for line in lines.iter().filter(|line| line.label.is_some()) {
            let (sx, sy) = view.to_screen(line.label_at.0, line.label_at.1);
            let label = line.label.clone().unwrap_or_default();
            let width = label.chars().count() as f32 * 5.6 + 10.;
            viewport = viewport.child(
                div()
                    .absolute()
                    .left(px(sx as f32 - width / 2.))
                    .top(px(sy as f32 - 7.))
                    .w(px(width))
                    .flex()
                    .justify_center()
                    .px(px(4.))
                    .rounded(px(3.))
                    .bg(color(base.bg))
                    .text_size(px(10.))
                    .text_color(color(if !line.accepted {
                        base.red
                    } else if line.dashed {
                        base.green
                    } else {
                        base.dim
                    }))
                    .child(label),
            );
        }
        viewport.into_any_element()
    }

    fn menu_layer(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(menu) = self.menu.clone() else {
            return Vec::new();
        };
        let base = theme().base;
        let (width, height) = self.view_size();
        let left = menu.local_x.clamp(8., (width - 280.).max(8.));
        let top = menu.local_y.clamp(8., (height - 360.).max(8.));
        let close = |this: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
            this.menu = None;
            cx.stop_propagation();
            cx.notify();
        };
        let backdrop = div()
            .id("workflow-menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(close))
            .on_mouse_down(MouseButton::Right, cx.listener(close));
        let mut rows = div().flex().flex_col().py(px(4.));
        if let Some(from) = &menu.from {
            let title = self.canvas.node_details(from).map(|node| node.title).unwrap_or_default();
            rows = rows.child(div().px(px(10.)).py(px(4.)).child(hint_text(format!("Add a node connected from {title}"))));
            rows = rows.child(self.catalog_rows(Some(from.clone()), cx));
        } else {
            for entry in self.canvas.menu(&menu.target) {
                let action = entry.action;
                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("workflow-menu-{action:?}")))
                        .px(px(10.))
                        .py(px(6.))
                        .text_size(text::control())
                        .text_color(color(if entry.enabled { base.text } else { base.faint }))
                        .when(entry.enabled, |row| {
                            row.cursor_pointer().hover(move |style| style.bg(color(base.panel_3))).on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.choose_action(action, cx);
                                }),
                            )
                        })
                        .child(entry.label),
                );
                if action == MenuAction::Add && menu.catalog {
                    rows = rows.child(self.catalog_rows(None, cx));
                }
            }
        }
        let panel = div()
            .id("workflow-menu")
            .occlude()
            .absolute()
            .left(px(left as f32))
            .top(px(top as f32))
            .w(px(268.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(rows);
        vec![backdrop.into_any_element(), panel.into_any_element()]
    }

    fn catalog_rows(&mut self, from: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let listed = self.canvas.catalog(from.as_deref());
        if listed.is_empty() {
            let note = if from.is_some() { "No node accepts what this node sends" } else { "No nodes to add" };
            return div().px(px(12.)).py(px(4.)).text_size(text::control()).text_color(color(base.faint)).child(note).into_any_element();
        }
        let mut column = div().flex().flex_col().pb(px(4.));
        for (index, entry) in listed.into_iter().enumerate() {
            let label = entry.menu_label();
            let subtitle = entry.subtitle.clone();
            let id = entry.id.clone();
            column = column.child(
                div()
                    .id(SharedString::from(format!("workflow-add-{index}")))
                    .px(px(16.))
                    .py(px(5.))
                    .flex()
                    .flex_col()
                    .cursor_pointer()
                    .hover(move |style| style.bg(color(base.panel_3)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.choose_catalog(id.clone(), cx);
                    }))
                    .child(div().text_size(text::control()).text_color(color(base.text)).child(label))
                    .child(div().text_size(px(11.)).text_color(color(base.faint)).child(subtitle)),
            );
        }
        column.into_any_element()
    }

    /// The panel beside the canvas for the selected node or line.
    fn inspector(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let body = match self.canvas.selection().cloned()? {
            Selection::Node(id) => self.node_inspector(self.canvas.node_details(&id)?, cx),
            Selection::Edge(link, part) => self.link_inspector(self.canvas.link_details(link)?, part, cx),
        };
        let base = theme().base;
        Some(
            div()
                .id("workflow-inspector")
                .flex_none()
                .w(px(INSPECTOR_W))
                .h_full()
                .overflow_y_scroll()
                .rounded(px(8.))
                .border_1()
                .border_color(color(base.line))
                .bg(color(base.panel))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(body)
                .into_any_element(),
        )
    }

    fn node_inspector(&mut self, node: NodeDetails, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(text::heading()).font_weight(FontWeight::SEMIBOLD).child(node.title.clone()))
            .child(hint_text(match (&node.container, node.lead) {
                (Some(container), true) => format!("{container} · Project Lead"),
                (Some(container), false) => container.clone(),
                (None, _) => "This node's plugin is not installed.".to_owned(),
            }))
            .child(section_title("Accepts"))
            .child(event_chips(&node.accepts, "Nothing"))
            .child(section_title("Sends"))
            .child(event_chips(&node.sends, "Nothing"));
        if let Some(lead) = &node.reports_to {
            column = column.child(section_title(format!("Reports to {lead}")));
            let none = ActionChoice { event: "No report".into(), accepted: true };
            let id = node.id.clone();
            column = column.child(choice_row(
                "workflow-report-none".into(),
                &none,
                node.report.is_none(),
                lead,
                cx.listener(move |this, _: &ClickEvent, _, cx| this.set_report(id.clone(), None, cx)),
            ));
            for (row, choice) in node.reports.iter().enumerate() {
                let current = node.report.as_deref() == Some(choice.event.as_str());
                let (id, event) = (node.id.clone(), choice.event.clone());
                column = column.child(choice_row(
                    format!("workflow-report-{row}"),
                    choice,
                    current,
                    lead,
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.set_report(id.clone(), Some(event.clone()), cx)),
                ));
            }
        }
        if node.harness_choice {
            column = column.child(section_title("Runs on")).child(self.harness_control(&node, cx));
        }
        column = column.child(section_title("Options"));
        if node.options.is_empty() {
            column = column.child(hint_text("This node has no options."));
        }
        for (option, value) in &node.options {
            column = column.child(self.option_control(&node.id, option, value, cx));
        }
        column = column.child(delete_button("Delete node", node.lead, cx));
        if node.lead {
            column = column.child(div().text_size(text::small()).text_color(color(base.faint)).child(
                autopilot_shared::projects::workflow_editor::EditError::LeadLocked.message(),
            ));
        }
        column.into_any_element()
    }

    /// The harness this plugin step runs on: the shared picker, the project
    /// default it uses without a choice, and why a saved choice cannot run.
    fn harness_control(&mut self, node: &NodeDetails, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let Some(catalog) = harness_picker::catalog(cx) else {
            return hint_text("The harness list has not loaded yet.").into_any_element();
        };
        let Some((view, problem)) = self.with_picker(cx, |ctx| {
            let selection = node_harness::selection_for(node.harness.as_ref(), ctx);
            (selection.view(ctx), node_harness::choice_problem(&selection, ctx))
        }) else {
            return hint_text("The harness list has not loaded yet.").into_any_element();
        };
        let fallback = {
            let harnesses = catalog.read(cx).harnesses();
            match &self.project {
                Some(project) => node_harness::default_harness(&project.configuration, project.harness_configuration(), harnesses),
                None => node_harness::default_harness(&Default::default(), &Default::default(), harnesses),
            }
        };
        let runs_on = if node.harness.is_some() {
            format!("This step's own choice. Without one: {}", fallback.label)
        } else {
            fallback.label.clone()
        };
        let warn = node.harness.is_none() && fallback.missing;
        let (instance, model) = (node.id.clone(), node.id.clone());
        let screen = cx.entity().downgrade();
        let model_screen = screen.clone();
        let picker = HarnessPicker::new(SharedString::from(format!("workflow-harness-{}", node.id)), view)
            .labels("Harness and account", "Model")
            .catalog(&catalog, cx)
            .disabled(self.saving || self.locked())
            .on_instance(move |choice, _, cx| {
                let _ = screen.update(cx, |this, cx| this.pick_harness(instance.clone(), |selection, ctx| selection.choose(choice, ctx), cx));
            })
            .on_model(move |value, _, cx| {
                let _ = model_screen.update(cx, |this, cx| this.pick_harness(model.clone(), |selection, _| selection.choose_model(&value), cx));
            });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .id(SharedString::from(format!("workflow-harness-default-{}", node.id)))
                    .text_size(text::small())
                    .text_color(color(if warn { base.red } else { base.dim }))
                    .child(runs_on),
            )
            .children(problem.map(|problem| div().text_size(text::small()).text_color(color(base.red)).child(problem)))
            .child(picker)
            .into_any_element()
    }

    fn option_control(&mut self, node: &str, option: &NodeOption, value: &Value, cx: &mut Context<Self>) -> AnyElement {
        let mut control = div().flex().items_center().gap(px(5.)).flex_wrap();
        let key = format!("workflow-option-{}", option.id);
        let screen = cx.entity().downgrade();
        let pick = |value: Value| {
            let (screen, node, option) = (screen.clone(), node.to_owned(), option.id.clone());
            move |_: &ClickEvent, _: &mut Window, app: &mut gpui::App| {
                let _ = screen.update(app, |this, cx| this.set_option(node.clone(), option.clone(), value.clone(), cx));
            }
        };
        match option.kind {
            NodeOptionKind::Toggle => {
                let on = value.as_bool().unwrap_or(false);
                for (label, state) in [("Off", false), ("On", true)] {
                    control = control.child(Chip::new(label).active(on == state).on_click(SharedString::from(format!("{key}-{label}")), pick(json!(state))));
                }
            }
            NodeOptionKind::Number => {
                let current = value.as_f64().unwrap_or(0.);
                let step = |delta: f64| {
                    let next = current + delta;
                    let inside = option.min.is_none_or(|min| next >= min) && option.max.is_none_or(|max| next <= max);
                    inside.then(|| if next.fract() == 0. { json!(next as i64) } else { json!(next) })
                };
                let (down, up) = (step(-1.), step(1.));
                control = control
                    .child(Button::new(SharedString::from(format!("{key}-down")), "−").disabled(down.is_none()).on_click(pick(down.unwrap_or(Value::Null))))
                    .child(div().min_w(px(24.)).flex().justify_center().text_size(text::control()).child(number_label(current)))
                    .child(Button::new(SharedString::from(format!("{key}-up")), "+").disabled(up.is_none()).on_click(pick(up.unwrap_or(Value::Null))));
            }
            NodeOptionKind::Choice => {
                for (index, choice) in option.choices.iter().enumerate() {
                    let active = value.as_str() == Some(choice.value.as_str());
                    control = control.child(
                        Chip::new(choice.title.clone()).active(active).on_click(SharedString::from(format!("{key}-{index}")), pick(json!(choice.value))),
                    );
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(text::control()).child(option.title.clone()))
            .child(control)
            .children(option.help.clone().map(hint_text))
            .into_any_element()
    }

    fn link_inspector(&mut self, link: LinkDetails, part: EdgePart, cx: &mut Context<Self>) -> AnyElement {
        let index = link.link;
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(text::heading()).font_weight(FontWeight::SEMIBOLD).child(format!("{} → {}", link.from, link.to)))
            .child(hint_text(match part {
                EdgePart::Action if link.report => format!("The report {} sends back to {}, the Project Lead.", link.from, link.to),
                EdgePart::Action => format!("The action {} sends along this line. {} must accept it.", link.from, link.to),
                EdgePart::Response => format!("The response {} sends back to {}.", link.to, link.from),
            }))
            .child(section_title(if link.report { "Report" } else { "Action" }));
        if link.actions.is_empty() {
            column = column.child(hint_text(format!("{} sends no actions this build knows.", link.from)));
        }
        for (row, choice) in link.actions.iter().enumerate() {
            let current = link.action.as_deref() == Some(choice.event.as_str());
            let event = choice.event.clone();
            column = column.child(choice_row(
                format!("workflow-action-{row}"),
                choice,
                current,
                &link.to,
                cx.listener(move |this, _: &ClickEvent, _, cx| this.set_action(index, event.clone(), cx)),
            ));
        }
        if link.report {
            return column.child(delete_button("Delete report", false, cx)).into_any_element();
        }
        column = column.child(section_title("Response"));
        let none = ActionChoice { event: "No response".into(), accepted: true };
        column = column.child(choice_row(
            "workflow-response-none".into(),
            &none,
            link.response.is_none(),
            &link.from,
            cx.listener(move |this, _: &ClickEvent, _, cx| this.set_response(index, None, cx)),
        ));
        for (row, choice) in link.responses.iter().enumerate() {
            let current = link.response.as_deref() == Some(choice.event.as_str());
            let event = choice.event.clone();
            column = column.child(choice_row(
                format!("workflow-response-{row}"),
                choice,
                current,
                &link.from,
                cx.listener(move |this, _: &ClickEvent, _, cx| this.set_response(index, Some(event.clone()), cx)),
            ));
        }
        let label = if part == EdgePart::Response { "Delete response" } else { "Delete line" };
        column.child(delete_button(label, false, cx)).into_any_element()
    }
}

/// The inspector's delete action for whatever is selected.
fn delete_button(label: &'static str, disabled: bool, cx: &mut Context<WorkflowScreen>) -> AnyElement {
    div()
        .pt(px(6.))
        .child(
            Button::new("workflow-inspector-delete", label)
                .danger()
                .disabled(disabled)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.delete_selection(cx))),
        )
        .into_any_element()
}

/// One action in the inspector: chosen, choosable, or refused because the receiving node does not accept it.
fn choice_row(
    id: String,
    choice: &ActionChoice,
    current: bool,
    receiver: &str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let base = theme().base;
    let mut row = div()
        .id(SharedString::from(id))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(5.))
        .border_1()
        .border_color(color(if current { base.accent } else { base.line_soft }))
        .bg(color(if current { base.panel_3 } else { base.panel }))
        .flex()
        .flex_col()
        .child(
            div()
                .text_size(text::control())
                .text_color(color(if choice.accepted { base.text } else { base.faint }))
                .child(choice.event.clone()),
        );
    if !choice.accepted {
        row = row.child(div().text_size(px(11.)).text_color(color(base.red)).child(format!("{receiver} does not accept this")));
    } else if !current {
        row = row.cursor_pointer().hover(move |style| style.bg(color(base.panel_3))).on_click(on_click);
    }
    row.into_any_element()
}

fn event_chips(events: &[String], empty: &str) -> AnyElement {
    if events.is_empty() {
        return hint_text(empty.to_owned()).into_any_element();
    }
    div()
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .children(events.iter().map(|event| Chip::new(event.clone()).small()))
        .into_any_element()
}

fn number_label(value: f64) -> String {
    if value.fract() == 0. {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// One line as painted.
#[derive(Clone)]
struct Line {
    points: Vec<(f64, f64)>,
    label: Option<String>,
    label_at: (f64, f64),
    dashed: bool,
    accepted: bool,
    selected: bool,
    provisional: bool,
}

impl Line {
    fn from_path(path: EdgePath, selected: bool) -> Self {
        Self {
            points: path.points,
            label: path.label,
            label_at: path.label_at,
            dashed: path.returning,
            accepted: path.accepted,
            selected,
            provisional: false,
        }
    }

    fn provisional(points: Vec<(f64, f64)>) -> Self {
        let end = points[points.len() - 1];
        Self { points, label: None, label_at: end, dashed: false, accepted: true, selected: false, provisional: true }
    }

    fn ink(&self) -> Hsla {
        self.rgba().into()
    }

    fn rgba(&self) -> gpui::Rgba {
        let base = theme().base;
        color(if self.provisional {
            base.amber
        } else if !self.accepted {
            base.red
        } else if self.dashed {
            base.green
        } else {
            base.accent
        })
    }
}

/// Dashes along a line's points, carried round its bends.
fn paint_dashed(window: &mut Window, points: &[Point<Pixels>], width: Pixels, ink: Hsla) {
    let mut path = PathBuilder::stroke(width);
    // How far along the line the pen has come, where the next dash starts or
    // stops, and whether the pen is down.
    let (mut walked, mut next, mut drawing) = (0., 0., false);
    for pair in points.windows(2) {
        let (x0, y0) = (f32::from(pair[0].x), f32::from(pair[0].y));
        let (dx, dy) = (f32::from(pair[1].x) - x0, f32::from(pair[1].y) - y0);
        let length = (dx * dx + dy * dy).sqrt();
        if length < f32::EPSILON {
            continue;
        }
        let at = |distance: f32| point(px(x0 + dx * distance / length), px(y0 + dy * distance / length));
        if drawing {
            path.move_to(at(0.));
        }
        while next - walked <= length {
            let here = at(next - walked);
            if drawing {
                path.line_to(here);
                next += DASH * 0.8;
            } else {
                path.move_to(here);
                next += DASH;
            }
            drawing = !drawing;
        }
        if drawing {
            path.line_to(at(length));
        }
        walked += length;
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, ink);
    }
}

/// A filled arrowhead at the line's end, pointing the way the line arrives.
fn paint_arrow(window: &mut Window, points: &[Point<Pixels>], ink: Hsla) {
    let Some(end) = points.last() else {
        return;
    };
    let (ex, ey) = (f32::from(end.x), f32::from(end.y));
    let reach = |point: &&Point<Pixels>| {
        let (dx, dy) = (ex - f32::from(point.x), ey - f32::from(point.y));
        dx * dx + dy * dy >= ARROW * ARROW * 4.
    };
    let Some(start) = points.iter().rev().find(reach) else {
        return;
    };
    let (dx, dy) = (ex - f32::from(start.x), ey - f32::from(start.y));
    let length = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = (dx / length, dy / length);
    let (bx, by) = (ex - ux * ARROW, ey - uy * ARROW);
    let mut path = PathBuilder::fill();
    path.move_to(point(px(ex), px(ey)));
    path.line_to(point(px(bx - uy * ARROW * 0.55), px(by + ux * ARROW * 0.55)));
    path.line_to(point(px(bx + uy * ARROW * 0.55), px(by - ux * ARROW * 0.55)));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, ink);
    }
}

fn node_card(node: &CanvasNode, view: Viewport, selected: bool) -> AnyElement {
    let base = theme().base;
    let rect = node_rect(node);
    let (left, top) = view.to_screen(rect.min_x, rect.min_y);
    let width = rect.width() * view.zoom;
    let height = rect.height() * view.zoom;
    let accent = match node.role {
        NodeRole::Trigger => base.amber,
        NodeRole::Entry => base.accent,
        NodeRole::Step if selected => base.accent,
        NodeRole::Step => base.faint,
    };
    let detail = if node.role == NodeRole::Entry {
        format!("{} · entry point", node.subtitle)
    } else {
        node.subtitle.clone()
    };
    div()
        .absolute()
        .left(px(left as f32))
        .top(px(top as f32))
        .w(px(width as f32))
        .h(px(height as f32))
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(1.))
        .rounded(px(8.))
        .border_1()
        .border_color(color(if selected || node.role != NodeRole::Step { accent } else { base.line }))
        .bg(color(if selected { base.panel_3 } else { base.panel_2 }))
        .child(
            div()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(accent))
                .child(node.role.label().to_uppercase()),
        )
        .child(
            div()
                .text_size(text::control())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.text))
                .child(node.title.clone()),
        )
        .child(div().text_size(px(11.)).text_color(color(base.dim)).child(detail))
        .child(port(height, true, base.line))
        .child(port(height, false, base.accent))
        .into_any_element()
}

fn port(height: f64, incoming: bool, fill: u32) -> AnyElement {
    let base = theme().base;
    let mut dot = div()
        .absolute()
        .top(px((height as f32 / 2.) - 5.))
        .w(px(10.))
        .h(px(10.))
        .rounded_full()
        .bg(color(fill))
        .border_1()
        .border_color(color(base.bg));
    dot = if incoming { dot.left(px(-5.)) } else { dot.right(px(-5.)) };
    dot.into_any_element()
}

fn lane_card(view: Viewport, x: f64, y: f64) -> AnyElement {
    let base = theme().base;
    let (left, top) = view.to_screen(x, y);
    div()
        .absolute()
        .left(px(left as f32))
        .top(px(top as f32))
        .w(px((NODE_W * view.zoom) as f32))
        .h(px((NODE_H * view.zoom) as f32))
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.))
        .rounded(px(8.))
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .child(
            div()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.faint))
                .child("TRIGGERS"),
        )
        .child(div().text_size(text::control()).text_color(color(base.dim)).child("None yet"))
        .into_any_element()
}
