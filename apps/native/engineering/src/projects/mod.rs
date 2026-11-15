//! The Projects screen: the portfolio grouped by stage (`ProjectsOverview`)
//! and a project's page with its tabs (`ProjectDetail`), the harness
//! assignment it saves, and the create / settings dialog (`ProjectDialog`).
//!
//! The host window owns the snapshot (projects, workstreams, harnesses,
//! providers) and passes it in; this screen loads only the planning tasks.
//! Every write is the web's `/api/commands` call; on success the screen asks
//! the host to re-read the snapshot, and nothing changes before the server
//! answers.

mod agents;
mod detail;
mod environments;
mod dialog;
mod harnesses;
mod import;
mod integrations;
pub(crate) mod new_task;
mod overview;
pub mod reorder;
mod routing;
mod tools;

use crate::screen::{self, ScreenEvent};
use autopilot_shared::api::{ApiClient, Harness, Project, Provider, Workstream};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::environments::EnvironmentLedger;
use autopilot_shared::projects::harness::HarnessDraft;
use autopilot_shared::projects::{DetailTab, Stage};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Count, TextInput};
use dialog::{DialogEvent, ProjectDialog};
use environments::EnvironmentDialog;
use gpui::{
    div, prelude::*, px, AnyElement, Context, Entity, EventEmitter, FocusHandle, FontWeight,
    MouseButton, MouseDownEvent, SharedString, Subscription, Window,
};
use new_task::{NewTaskDialog, NewTaskEvent};
use std::rc::Rc;

/// One write's progress: pending, then the server's refusal or a note.
#[derive(Debug, Clone, Default)]
pub struct WriteStatus {
    pub busy: bool,
    pub error: Option<String>,
    pub note: Option<String>,
}

impl WriteStatus {
    fn start(&mut self) {
        *self = WriteStatus {
            busy: true,
            ..Default::default()
        };
    }

    pub fn banners(&self) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(note) = &self.note {
            out.push(Banner::neutral(note.clone()).into_any_element());
        }
        if let Some(error) = &self.error {
            out.push(Banner::error(error.clone()).into_any_element());
        }
        out
    }
}

/// The harness tab's edit of one project's assignment, or of the defaults
/// every project inherits.
#[derive(Default)]
struct HarnessEdit {
    project_id: String,
    draft: Option<HarnessDraft>,
    status: WriteStatus,
    /// The tab edits the global defaults instead of this project.
    global: bool,
    /// The global harness defaults, once read.
    defaults: Option<serde_json::Map<String, serde_json::Value>>,
    defaults_error: Option<String>,
}

pub struct ProjectsScreen {
    client: ApiClient,
    /// The sidebar's "Project managers" group is expanded.
    pm_group_open: bool,
    projects: Vec<Project>,
    workstreams: Vec<Workstream>,
    harnesses: Vec<Harness>,
    providers: Vec<Provider>,
    /// The host has sent a snapshot; until then nothing is "empty".
    loaded: bool,
    tasks: Option<Vec<ProjectTask>>,
    tasks_read: screen::Coalesced,
    tasks_error: Option<String>,
    environments: Option<EnvironmentLedger>,
    environments_read: screen::Coalesced,
    environments_error: Option<String>,
    environment_dialog: Option<(Entity<EnvironmentDialog>, Subscription)>,
    query: Entity<TextInput>,
    stage: Option<Stage>,
    open: Option<String>,
    tab: DetailTab,
    harness: HarnessEdit,
    /// The project's Jev key is write-only; the field starts blank.
    routing_key: Entity<TextInput>,
    routing_status: WriteStatus,
    reorder: WriteStatus,
    dialog: Option<(Entity<ProjectDialog>, Subscription)>,
    agents: Option<Entity<agents::AgentsPanel>>,
    tools: Option<Entity<tools::ToolsPanel>>,
    import: Option<(Entity<import::ImportDialog>, Subscription)>,
    integrations: Option<(Entity<integrations::IntegrationsPanel>, Subscription)>,
    routing: Option<(Entity<routing::RoutingPanel>, Subscription)>,
    new_task: Option<(Entity<NewTaskDialog>, Subscription)>,
    dragging: Option<String>,
    focus: FocusHandle,
    focus_requested: bool,
    _query: Subscription,
}

impl EventEmitter<ScreenEvent> for ProjectsScreen {}

impl ProjectsScreen {
    pub fn new(
        client: ApiClient,
        open: Option<String>,
        tab: Option<DetailTab>,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new("Find a project or repository…", cx));
        let observe = cx.observe(&query, |_, _, cx| cx.notify());
        let routing_key = cx.new(|cx| TextInput::new("Jev API key", cx).secret());
        let mut screen = Self {
            client,
            pm_group_open: true,
            projects: Vec::new(),
            workstreams: Vec::new(),
            harnesses: Vec::new(),
            providers: Vec::new(),
            loaded: false,
            tasks: None,
            tasks_read: screen::Coalesced::default(),
            tasks_error: None,
            environments: None,
            environments_read: screen::Coalesced::default(),
            environments_error: None,
            environment_dialog: None,
            query,
            stage: None,
            open,
            tab: tab.unwrap_or_default(),
            harness: HarnessEdit::default(),
            routing_key,
            routing_status: WriteStatus::default(),
            reorder: WriteStatus::default(),
            dialog: None,
            agents: None,
            tools: None,
            import: None,
            integrations: None,
            routing: None,
            new_task: None,
            dragging: None,
            focus: cx.focus_handle(),
            focus_requested: false,
            _query: observe,
        };
        screen.load_tasks(cx);
        if screen.tab == DetailTab::Environments {
            screen.load_environments(cx);
        }
        screen
    }

    /// The open project page, for the host's state file.
    pub fn opened(&self) -> Option<(&str, DetailTab)> {
        self.open.as_deref().map(|id| (id, self.tab))
    }

    pub fn set_data(
        &mut self,
        projects: Vec<Project>,
        workstreams: Vec<Workstream>,
        harnesses: Vec<Harness>,
        providers: Vec<Provider>,
        cx: &mut Context<Self>,
    ) {
        self.loaded = true;
        self.projects = projects;
        self.workstreams = workstreams;
        self.harnesses = harnesses;
        self.providers = providers;
        if let Some((dialog, _)) = &self.dialog {
            let projects = self.projects.clone();
            dialog.update(cx, |dialog, cx| dialog.set_projects(projects, cx));
        }
        if let Some((dialog, _)) = &self.new_task {
            let projects = self.projects.clone();
            dialog.update(cx, |dialog, cx| dialog.set_data(projects, cx));
        }
        cx.notify();
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        if matches!(message, StreamMessage::Other(kind) if kind == "board" || kind == "projects") {
            self.load_tasks(cx);
            if self.tab == DetailTab::Environments {
                self.load_environments(cx);
            }
        }
    }

    fn load_tasks(&mut self, cx: &mut Context<Self>) {
        if !self.tasks_read.start() {
            return;
        }
        screen::fetch(
            &self.client,
            cx,
            |client| client.project_tasks(),
            |this, result, cx| {
                if this.tasks_read.finish() {
                    this.load_tasks(cx);
                }
                match result {
                    Ok(tasks) => {
                        this.tasks = Some(tasks);
                        this.tasks_error = None;
                    }
                    Err(error) => this.tasks_error = Some(error.message()),
                }
            },
        );
    }

    fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn open_project(&mut self, id: String, cx: &mut Context<Self>) {
        self.open_project_tab(id, DetailTab::Overview, cx);
    }

    /// Open a project directly on one tab (the status bar's "Project settings").
    pub fn open_project_tab(&mut self, id: String, tab: DetailTab, cx: &mut Context<Self>) {
        self.open = Some(id);
        self.tab = tab;
        self.reorder = WriteStatus::default();
        self.environments = None;
        self.environments_error = None;
        if tab == DetailTab::Environments {
            self.load_environments(cx);
        }
        self.focus_requested = true;
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    pub fn close_project(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.environments = None;
        self.environments_error = None;
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    fn set_tab(&mut self, tab: DetailTab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == DetailTab::Environments {
            self.load_environments(cx);
        }
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    fn go(
        &mut self,
        screen: autopilot_shared::surface::Screen,
        project: Option<String>,
        workstream: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(ScreenEvent::Open {
            screen,
            project,
            workstream,
        });
    }

    /// The project dialog: `None` creates, `Some(id)` manages that project.
    fn show_dialog(
        &mut self,
        managing: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (client, projects) = (self.client.clone(), self.projects.clone());
        let dialog = cx.new(|cx| ProjectDialog::new(client, projects, managing, window, cx));
        let subscription = cx.subscribe(&dialog, |this, _, event: &DialogEvent, cx| match event {
            DialogEvent::Close => {
                this.dialog = None;
                cx.notify();
            }
            DialogEvent::Changed => cx.emit(ScreenEvent::Refresh),
            DialogEvent::Created(id) => {
                this.dialog = None;
                cx.emit(ScreenEvent::Refresh);
                this.open_project(id.clone(), cx);
            }
        });
        self.dialog = Some((dialog, subscription));
        cx.notify();
    }

    /// New task, starting on `project`; a created task opens in Engineering.
    fn show_new_task(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        let (client, projects) = (self.client.clone(), self.projects.clone());
        let dialog = cx.new(|cx| NewTaskDialog::new(client, projects, Some(project), window, cx));
        let subscription = cx.subscribe(&dialog, |this, _, event: &NewTaskEvent, cx| match event {
            NewTaskEvent::Close => {
                this.new_task = None;
                cx.notify();
            }
            NewTaskEvent::Created {
                project,
                workstream,
            } => {
                this.new_task = None;
                cx.emit(ScreenEvent::Refresh);
                if let Some(id) = workstream {
                    this.go(
                        autopilot_shared::surface::Screen::Engineering,
                        Some(project.clone()),
                        Some(id.clone()),
                        cx,
                    );
                }
                cx.notify();
            }
        });
        self.new_task = Some((dialog, subscription));
        cx.notify();
    }
}

impl ProjectsScreen {
    /// The Head of Product and one project manager per project. Both open in
    /// Planning: the Head of Product across all projects, a manager on its
    /// project's conversation. The open project page's manager is selected.
    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self
            .projects
            .iter()
            .map(|project| crate::shell::sidebar::Row {
                title: project.name.clone().into(),
                sub: "Project manager".into(),
                dot: None,
            })
            .collect();
        let ids: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
        let owner = cx.entity().downgrade();
        let toggle = owner.clone();
        let managers = crate::shell::sidebar::RowGroup {
            key: "supervisor-project-managers".into(),
            label: "Project managers".into(),
            rows: Rc::new(rows),
            open: self.pm_group_open,
            first: true,
            attention: false,
            selected: self
                .open
                .as_ref()
                .and_then(|open| self.projects.iter().position(|p| &p.id == open)),
            empty: "No projects yet".into(),
        }
        .render(
            move |open, _, cx| {
                let _ = toggle.update(cx, |this, cx| {
                    this.pm_group_open = open;
                    cx.notify();
                });
            },
            move |ix, _, cx| {
                if let Some(id) = ids.get(ix) {
                    let _ = owner.update(cx, |_, cx| {
                        cx.emit(ScreenEvent::OpenPm {
                            project: id.clone(),
                            conversation: None,
                        })
                    });
                }
            },
        );
        let head = div()
            .p(px(12.))
            .child(
                autopilot_ui::Button::new("head-of-product", "Head of Product · All projects")
                    .full_width()
                    .on_click(cx.listener(|_, _: &gpui::ClickEvent, _, cx| {
                        cx.emit(ScreenEvent::OpenSupervisor)
                    })),
            )
            .into_any_element();
        screen::list_column(head, vec![managers]).into_any_element()
    }
}

impl Render for ProjectsScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.open.is_none() || self.tab != DetailTab::Integrations {
            self.integrations = None;
        }
        if std::mem::take(&mut self.focus_requested) {
            window.focus(&self.focus);
        }
        let page = match self.open.clone().and_then(|id| self.project(&id).cloned()) {
            _ if !self.loaded => div()
                .p(px(18.))
                .child(empty("Loading projects…"))
                .into_any_element(),
            Some(project) => self.render_detail(&project, window, cx),
            None => self.render_overview(window, cx),
        };
        div()
            .key_context(reorder::CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::move_earlier))
            .on_action(cx.listener(Self::move_later))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus);
                    }
                }),
            )
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .id("projects-screen")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .bg(color(theme().base.bg))
                            .child(div().flex_none().child(page)),
                    ),
            )
            .children(self.dialog.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.import.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.new_task.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.environment_dialog.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}

/* -------------------------------------------------------------------- */
/* Shared layout                                                         */
/* -------------------------------------------------------------------- */

/// `.project-detail-panel`: a titled section of the project page.
pub fn panel(
    title: impl Into<SharedString>,
    count: Option<usize>,
    trailing: Vec<AnyElement>,
) -> gpui::Div {
    let base = theme().base;
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(13.))
        .py(px(12.))
        .rounded(px(9.))
        .border_1()
        .border_color(color(base.line_soft))
        .bg(color(base.panel))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .min_h(px(22.))
                .text_size(text::control())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.dim))
                .child(title.into())
                .children(count.map(Count::new))
                .child(div().flex_1())
                .children(trailing),
        )
}

/// `.project-detail-empty`: a dashed note inside a panel.
pub fn empty(text_: impl Into<SharedString>) -> gpui::Div {
    let base = theme().base;
    div()
        .p(px(12.))
        .rounded(px(7.))
        .border_1()
        .border_dashed()
        .border_color(color(base.line_soft))
        .text_size(text::control())
        .line_height(px(18.))
        .text_color(color(base.faint))
        .child(text_.into())
}

/// Body copy in a note panel.
pub fn prose(text_: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(text::control())
        .line_height(px(18.))
        .text_color(color(theme().base.dim))
        .child(text_.into())
}

/// `.project-detail-columns`: a wide panel row, then two columns.
pub fn columns(wide: Vec<AnyElement>, pair: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .children(wide)
        .when(!pair.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .gap(px(10.))
                    .children(pair.into_iter().map(|p| div().flex_1().min_w_0().child(p))),
            )
        })
}
