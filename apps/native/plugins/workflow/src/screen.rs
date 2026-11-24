//! The workflow canvas: pan, zoom, select, move, connect, and the right-click
//! menu. The graph is the project's stored workflow. A project that has not
//! saved one is drawn as the default workflow, and each edit saves it.

use autopilot_kit::screen;
use autopilot_plugin::Workspace;
use autopilot_shared::api::ApiClient;
use autopilot_shared::layout::WorkspaceConfig;
use autopilot_shared::projects::workflow::default_project_workflow;
use autopilot_shared::projects::workflow_editor::{
    container_offers, context_menu, in_port, node_rect, out_port, ContainerOffer, CanvasNode, Hit, MenuEffect, NodeRole,
    WorkflowCanvas, NODE_H, NODE_W,
};
use autopilot_shared::projects::workflow::ProjectWorkflowSource;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::viewport::{wheel_zoom, Viewport, ZoomRange};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button};
use gpui::{
    canvas, div, point, prelude::*, px, AnyElement, Bounds, ClickEvent, Context, FocusHandle, Focusable, FontWeight,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, ScrollDelta,
    ScrollWheelEvent, SharedString, Window,
};
use std::cell::Cell;
use std::rc::Rc;

const ZOOM: ZoomRange = ZoomRange { min: 0.35, max: 2.0 };
const DRAG_SLOP: f64 = 4.;
const DEFAULT_NOTE: &str = "Showing the default workflow. Edits are saved on this project.";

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
    catalog: bool,
}

pub struct WorkflowScreen {
    client: Option<ApiClient>,
    project_id: Option<String>,
    project_name: String,
    offers: Vec<ContainerOffer>,
    canvas: WorkflowCanvas,
    loading: bool,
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
        Self::from_canvas(Some(client), WorkflowCanvas::showing(default_project_workflow().clone(), Vec::new()), false, cx)
    }

    /// The default workflow, for a capture. Nothing is saved.
    pub fn preview(menu: bool, cx: &mut Context<Self>) -> Self {
        let offers = container_offers(&WorkspaceConfig::default().plugins);
        Self::from_canvas(
            None,
            WorkflowCanvas::showing(default_project_workflow().clone(), offers),
            menu,
            cx,
        )
    }

    fn from_canvas(client: Option<ApiClient>, canvas: WorkflowCanvas, menu: bool, cx: &mut Context<Self>) -> Self {
        let mut screen = Self {
            client,
            project_id: None,
            project_name: String::new(),
            offers: Vec::new(),
            canvas,
            loading: false,
            saving: false,
            generation: 0,
            viewport: Viewport::default(),
            fitted: false,
            status: DEFAULT_NOTE.to_owned(),
            drag: None,
            menu: None,
            bounds: Rc::default(),
            focus: cx.focus_handle(),
        };
        if menu {
            screen.menu = Some(OpenMenu { local_x: 36., local_y: 36., world_x: 0., world_y: 0., catalog: true });
        }
        screen
    }

    pub fn set_project(&mut self, id: Option<String>, name: String, offers: Vec<ContainerOffer>, cx: &mut Context<Self>) {
        let same = self.project_id == id;
        self.project_name = name;
        self.offers = offers.clone();
        if same {
            self.canvas.set_offers(offers);
            cx.notify();
            return;
        }
        self.project_id = id;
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
                        let note = match view.source {
                            ProjectWorkflowSource::Default => DEFAULT_NOTE,
                            ProjectWorkflowSource::Saved => "Saved workflow.",
                        };
                        this.canvas = WorkflowCanvas::from_view(&view, this.offers.clone());
                        this.status = note.into();
                    }
                    Err(error) => {
                        this.canvas = WorkflowCanvas::showing(default_project_workflow().clone(), this.offers.clone());
                        this.status = error.to_string();
                    }
                }
            },
        );
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        if self.loading {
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
                        let selected = this.canvas.selected().map(str::to_owned);
                        this.canvas = WorkflowCanvas::from_view(&view, this.offers.clone());
                        this.canvas.select(selected);
                        this.status = "Saved".into();
                    }
                    Err(error) => this.status = error.to_string(),
                }
            },
        );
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
        if self.loading {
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
                self.canvas.select(Some(id.clone()));
                self.drag = Some(Drag::Connect { from: id, x: world.0, y: world.1 });
            }
            Hit::Node(index) => {
                let (id, x, y) = {
                    let node = &self.canvas.nodes()[index];
                    (node.id.clone(), node.x, node.y)
                };
                self.canvas.select(Some(id.clone()));
                self.drag = Some(Drag::Move {
                    id,
                    from_x: local.0,
                    from_y: local.1,
                    origin_x: x,
                    origin_y: y,
                    moved: false,
                });
            }
            Hit::Canvas => {
                self.canvas.select(None);
                self.drag = Some(Drag::Pan { from_x: local.0, from_y: local.1, pan: self.viewport.pan });
            }
        }
        cx.notify();
    }

    fn pointer_right(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        cx.stop_propagation();
        window.focus(&self.focus);
        let Some(local) = self.local(event.position) else {
            return;
        };
        let world = self.viewport.to_world(local.0, local.1);
        let hit = self.canvas.hit(world.0, world.1);
        let id = self.canvas.id_at(hit).map(str::to_owned);
        self.canvas.select(id);
        self.drag = None;
        self.menu = Some(OpenMenu {
            local_x: local.0,
            local_y: local.1,
            world_x: world.0,
            world_y: world.1,
            catalog: false,
        });
        cx.notify();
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
                let target = local
                    .map(|point| self.viewport.to_world(point.0, point.1))
                    .and_then(|world| self.canvas.id_at(self.canvas.hit(world.0, world.1)).map(str::to_owned));
                if let Some(to) = target {
                    match self.canvas.connect(&from, &to) {
                        Ok(()) => self.commit(cx),
                        Err(error) => self.status = error.message().into(),
                    }
                }
                cx.notify();
            }
            Drag::Pan { .. } => {}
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

    fn choose_action(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        if id == "add" {
            if let Some(menu) = self.menu.as_mut() {
                menu.catalog = true;
            }
            cx.notify();
            return;
        }
        let at = self.menu.as_ref().map(|menu| (menu.world_x, menu.world_y)).unwrap_or((0., 0.));
        let effect = self.canvas.apply_menu(id, at, None);
        self.menu = None;
        if effect == MenuEffect::Unimplemented {
            self.status = "That action is not yet implemented.".into();
        }
        cx.notify();
    }

    fn choose_catalog(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let at = self.menu.as_ref().map(|menu| (menu.world_x, menu.world_y)).unwrap_or((0., 0.));
        let Some(entry) = self.canvas.catalog().get(index).cloned() else {
            return;
        };
        match self.canvas.apply_menu("add", at, Some(&entry)) {
            MenuEffect::Added(_) => {
                self.menu = None;
                self.commit(cx);
            }
            MenuEffect::Refused(error) => {
                self.menu = None;
                self.status = error.message().into();
            }
            _ => {}
        }
        cx.notify();
    }
}

pub fn sync(screen: &mut WorkflowScreen, app: &Workspace, cx: &mut Context<WorkflowScreen>) {
    let id = app.scope.project_id().map(str::to_owned);
    let name = app.scope_project().map(|project| project.name.clone()).unwrap_or_default();
    screen.set_project(id, name, container_offers(&app.config.plugins), cx);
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
                "The project lead is the entry. Links are labeled with the event that carries work across them.",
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
        div().relative().flex_1().min_h_0().mx(px(12.)).mb(px(8.)).child(canvas).children(menu).into_any_element()
    }

    fn canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let session = self.canvas.clone();
        let view = self.viewport;
        let selected = self.canvas.selected().map(str::to_owned);
        let bounds_cell = self.bounds.clone();
        let mut edges = edge_lines(&session);
        if let Some(Drag::Connect { from, x, y }) = &self.drag {
            if let Some(node) = session.node(from) {
                let (x1, y1) = out_port(node);
                edges.push(DrawnEdge { x1, y1, x2: *x, y2: *y, label: None, provisional: true });
            }
        }
        let paint_edges = edges.clone();
        let edge_color = color(base.accent);
        let provisional_color = color(base.amber);
        let ground = canvas(
            move |bounds, _, _| bounds_cell.set(Some(bounds)),
            move |bounds, _, window, _| {
                let at = |x: f64, y: f64| {
                    let (sx, sy) = view.to_screen(x, y);
                    point(bounds.origin.x + px(sx as f32), bounds.origin.y + px(sy as f32))
                };
                for edge in &paint_edges {
                    let start = at(edge.x1, edge.y1);
                    let end = at(edge.x2, edge.y2);
                    let mid = point(
                        px((f32::from(start.x) + f32::from(end.x)) / 2.),
                        px((f32::from(start.y) + f32::from(end.y)) / 2.),
                    );
                    let mut path = PathBuilder::stroke(px(if edge.provisional { 1.2 } else { 1.6 }));
                    path.move_to(start);
                    path.curve_to(end, mid);
                    if let Ok(path) = path.build() {
                        window.paint_path(path, if edge.provisional { provisional_color } else { edge_color });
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
            viewport = viewport.child(node_card(node, view, selected.as_deref() == Some(node.id.as_str())));
        }
        for edge in edges.iter().filter(|edge| edge.label.is_some()) {
            let (sx, sy) = view.to_screen((edge.x1 + edge.x2) / 2., (edge.y1 + edge.y2) / 2.);
            viewport = viewport.child(
                div()
                    .absolute()
                    .left(px(sx as f32 - 8.))
                    .top(px(sy as f32 - 16.))
                    .px(px(4.))
                    .rounded(px(3.))
                    .bg(color(base.bg))
                    .text_size(px(10.))
                    .text_color(color(base.dim))
                    .child(edge.label.clone().unwrap_or_default()),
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
        let backdrop = div()
            .id("workflow-menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.menu = None;
                cx.stop_propagation();
                cx.notify();
            }));
        let mut rows = div().flex().flex_col().py(px(4.));
        for entry in context_menu() {
            let id = entry.id;
            let label = entry.label.clone();
            let implemented = entry.implemented;
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("workflow-menu-{id}")))
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(text::control())
                    .text_color(color(if implemented { base.text } else { base.faint }))
                    .cursor_pointer()
                    .hover(move |style| style.bg(color(base.panel_3)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.choose_action(id, cx);
                    }))
                    .child(label),
            );
            if id == "add" && menu.catalog {
                rows = rows.child(self.catalog_rows(cx));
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

    fn catalog_rows(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let listed: Vec<_> = self.canvas.catalog().to_vec();
        if listed.is_empty() {
            return div()
                .px(px(12.))
                .py(px(4.))
                .text_size(text::control())
                .text_color(color(base.faint))
                .child("No nodes to add")
                .into_any_element();
        }
        let mut column = div().flex().flex_col().pb(px(4.));
        for (index, entry) in listed.iter().enumerate() {
            let label = entry.menu_label();
            let subtitle = entry.subtitle.clone();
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
                        this.choose_catalog(index, cx);
                    }))
                    .child(div().text_size(text::control()).text_color(color(base.text)).child(label))
                    .child(div().text_size(px(11.)).text_color(color(base.faint)).child(subtitle)),
            );
        }
        column.into_any_element()
    }
}

#[derive(Clone)]
struct DrawnEdge {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    label: Option<String>,
    provisional: bool,
}

fn edge_lines(session: &WorkflowCanvas) -> Vec<DrawnEdge> {
    let mut lines = Vec::new();
    for edge in session.edges() {
        let (Some(from), Some(to)) = (session.node(&edge.from), session.node(&edge.to)) else {
            continue;
        };
        let (x1, y1) = out_port(from);
        let (x2, y2) = in_port(to);
        lines.push(DrawnEdge { x1, y1, x2, y2, label: edge.label.clone(), provisional: false });
    }
    lines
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
        NodeRole::Step => base.line,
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
        .border_color(color(if selected { base.accent } else { accent }))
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
