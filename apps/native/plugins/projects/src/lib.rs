//! The Projects screen, the home for everything above one project and for
//! each project: the Head of Product who supervises every project
//! ([`supervisor`]), the portfolio grouped by stage ([`overview`]), and a
//! project's page ([`detail`]) with its Overview, Design and grouped
//! Settings ([`settings`], laid out by `autopilot_shared::projects::sections`).
//!
//! The host window owns the snapshot (projects, workstreams, harnesses,
//! providers) and passes it in; this screen loads only the planning tasks.
//! Every write is the web's `/api/commands` call; on success the screen asks
//! the host to re-read the snapshot, and nothing changes before the server
//! answers.

mod agents;
mod applications;
mod detail;
mod environments;
mod dialog;
mod harnesses;
mod import;
mod integrations;
mod overview;
mod playbook;
mod plugin;
pub mod reorder;
mod routing;
pub use routing::RoutingPanel;
mod settings;
mod supervisor;
mod tools;
mod vault;
pub mod services;
mod virtual_desktop;

pub use plugin::ProjectsPlugin;
/// For the fixture example; the host reaches it through the Projects view.
pub use supervisor::SupervisorScreen;

pub use autopilot_kit::tracker_panel::TrackerPanels;
use autopilot_kit::panel::{columns, empty, panel, prose};
pub use autopilot_kit::{harness_editor, new_task, WriteStatus};

use autopilot_kit::OtherTabs;
use autopilot_shared::layout::WorkspaceConfig;

use autopilot_kit::screen::{self, show, ScreenEvent};
use autopilot_shared::api::{ApiClient, Harness, Project, Provider, Workstream};
use autopilot_shared::present::count_noun;
use autopilot_shared::design::ProjectTask;
use autopilot_shared::environments::EnvironmentLedger;
use autopilot_shared::projects::sections::{self, Area, Home, ProjectPage};
use autopilot_shared::projects::{DetailTab, Stage};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::TextInput;
use dialog::{DialogEvent, DialogMode, ProjectDialog};
use environments::EnvironmentDialog;
use autopilot_chat::WidgetRegistry;
use autopilot_ui::markdown::LinkHandler;
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    MouseButton, MouseDownEvent, ScrollHandle, Subscription, Window,
};
use new_task::{NewTaskDialog, NewTaskEvent};
use std::rc::Rc;

pub struct ProjectsScreen {
    client: ApiClient,
    /// The sidebar's "Projects" group is expanded.
    pm_group_open: bool,
    /// What shows when no project is open.
    home: Home,
    /// The Head of Product: its one surface, kept alive across pages so its
    /// conversation and routing survive. Absent on the Settings tab.
    supervisor: Option<Entity<SupervisorScreen>>,
    /// This is the Settings tab of the Planning view: only the settings of
    /// the project in scope, without the portfolio around them.
    settings_only: bool,
    /// The open project's default-branch CI, on its Overview.
    default_ci: Entity<autopilot_kit::project_ci::ProjectCiPanel>,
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
    environments_detecting: bool,
    environment_dialog: Option<(Entity<EnvironmentDialog>, Subscription)>,
    query: Entity<TextInput>,
    stage: Option<Stage>,
    open: Option<String>,
    tab: ProjectPage,
    /// Keyboard stops for the project page's area strip and settings list.
    area_focus: Vec<FocusHandle>,
    settings_focus: Vec<FocusHandle>,
    areas_scroll: ScrollHandle,
    settings_scroll: ScrollHandle,
    /// The project page's tabs, as the layout orders them.
    tabs: Vec<DetailTab>,
    /// The tabs other plugins contribute to the project page.
    others: OtherTabs,
    /// The open project's harness editor, by project id.
    harness_editor: Option<(String, Entity<harness_editor::HarnessEditor>)>,
    _harness_events: Option<Subscription>,
    /// The open project's playbook editor, by project id.
    playbook_editor: Option<(String, Entity<playbook::PlaybookEditor>)>,
    _playbook_events: Option<Subscription>,
    /// The open project's Services panel, by project id.
    services: Option<(String, Entity<services::ServicesPanel>)>,
    /// The open project's Jev key field, by project id.
    routing_key: Option<(String, Entity<autopilot_kit::jev_key::JevKeyField>)>,
    _routing_key_events: Option<Subscription>,
    reorder: WriteStatus,
    /// The open project's applications panel: its name field and last write.
    application_field: Option<applications::ApplicationsField>,
    applications: WriteStatus,
    virtual_desktop: WriteStatus,
    dialog: Option<(Entity<ProjectDialog>, Subscription)>,
    agents: Option<Entity<agents::AgentsPanel>>,
    tools: Option<Entity<tools::ToolsPanel>>,
    /// The open project's Vault page, by project id.
    vault: Option<(String, Entity<vault::VaultPage>)>,
    import: Option<(Entity<import::ImportDialog>, Subscription)>,
    /// The connection panels of the trackers in effect, for the project on show.
    trackers: TrackerPanels,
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
        links: LinkHandler,
        widgets: Rc<WidgetRegistry>,
        home: Home,
        open: Option<String>,
        tab: Option<ProjectPage>,
        cx: &mut Context<Self>,
    ) -> Self {
        let supervisor = cx.new(|cx| SupervisorScreen::new(client.clone(), links, widgets, cx));
        let mut screen = Self::assemble(client, Some(supervisor.clone()), home, open, tab, cx);
        // A saved state may name a settings page, which is no longer here.
        screen.tab = screen.page_here(screen.tab);
        cx.subscribe(&supervisor, |this, _, event: &ScreenEvent, cx| match event {
            // A project named by the Head of Product opens here, on its page.
            ScreenEvent::Open {
                handles: show::PROJECTS,
                project: Some(id),
                workstream: None,
            } => this.open_project(id.clone(), cx),
            event => cx.emit(event.clone()),
        })
        .detach();
        screen.load_tasks(cx);
        if screen.on(DetailTab::Environments) {
            screen.load_environments(cx);
        }
        screen
    }

    /// The Settings tab of the Planning view: the settings pages of the
    /// project in scope (see [`ProjectsScreen::set_scope`]).
    pub fn settings(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let mut screen = Self::assemble(client, None, Home::default(), None, None, cx);
        screen.settings_only = true;
        screen.tab = ProjectPage::General;
        screen
    }

    fn assemble(
        client: ApiClient,
        supervisor: Option<Entity<SupervisorScreen>>,
        home: Home,
        open: Option<String>,
        tab: Option<ProjectPage>,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new("Find a project or repository…", cx));
        let observe = cx.observe(&query, |_, _, cx| cx.notify());
        let default_ci = cx.new(|_| autopilot_kit::project_ci::ProjectCiPanel::new(client.clone()));
        Self {
            client,
            pm_group_open: true,
            home,
            supervisor,
            settings_only: false,
            default_ci,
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
            environments_detecting: false,
            environment_dialog: None,
            query,
            stage: None,
            open,
            tab: tab.unwrap_or_default(),
            area_focus: Vec::new(),
            settings_focus: Vec::new(),
            areas_scroll: ScrollHandle::new(),
            settings_scroll: ScrollHandle::new(),
            tabs: DetailTab::ALL.to_vec(),
            others: OtherTabs::default(),
            harness_editor: None,
            _harness_events: None,
            playbook_editor: None,
            services: None,
            _playbook_events: None,
            routing_key: None,
            _routing_key_events: None,
            reorder: WriteStatus::default(),
            application_field: None,
            applications: WriteStatus::default(),
            virtual_desktop: WriteStatus::default(),
            dialog: None,
            agents: None,
            tools: None,
            vault: None,
            import: None,
            trackers: TrackerPanels::default(),
            routing: None,
            new_task: None,
            dragging: None,
            focus: cx.focus_handle(),
            focus_requested: false,
            _query: observe,
        }
    }

    /// The open project page, for the host's state file.
    pub fn opened(&self) -> Option<(&str, ProjectPage)> {
        self.open.as_deref().map(|id| (id, self.tab))
    }

    /// What shows when no project is open, for the host's state file.
    pub fn home(&self) -> Home {
        self.home
    }

    /// Whether the open page is this tab.
    fn on(&self, tab: DetailTab) -> bool {
        self.tab == ProjectPage::Tab(tab)
    }

    /// The Head of Product's last turn, for the status bar, while it shows.
    pub fn chat_turn(&self, cx: &gpui::App) -> Option<autopilot_shared::chat::ChatTurnState> {
        (self.open.is_none() && self.home == Home::HeadOfProduct)
            .then(|| self.supervisor.as_ref()?.read(cx).turn(cx))
            .flatten()
    }

    /// Show the Head of Product: the one front door to it.
    pub fn show_supervisor(&mut self, cx: &mut Context<Self>) {
        self.show_home(Home::HeadOfProduct, cx);
    }

    fn show_home(&mut self, home: Home, cx: &mut Context<Self>) {
        self.home = home;
        self.open = None;
        self.environments = None;
        self.environments_error = None;
        cx.emit(ScreenEvent::Changed);
        cx.notify();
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
        self.others.on_stream(message, cx);
        if let Some(supervisor) = &self.supervisor {
            supervisor.update(cx, |screen, cx| screen.on_stream(message, cx));
        }
        // A computer reported a service's state (`runtime`), or the project changed.
        if matches!(message, StreamMessage::Other(kind) if kind == "runtime" || kind == "projects") {
            if let Some((_, services)) = &self.services {
                services.update(cx, |panel, cx| panel.load(cx));
            }
        }
        if matches!(message, StreamMessage::Other(kind) if kind == "board" || kind == "projects") {
            self.load_tasks(cx);
            if self.on(DetailTab::Environments) {
                self.load_environments(cx);
            }
        }
    }

    fn load_tasks(&mut self, cx: &mut Context<Self>) {
        if !self.tasks_read.start() {
            return;
        }
        screen::query(
            &self.client,
            cx,
            |client| client.project_tasks(),
            |this, result, stage, cx| {
                if stage.refreshing() && this.tasks.is_some() {
                    return;
                }
                if !stage.refreshing() && this.tasks_read.finish() {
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
        self.open_project_tab(id, DetailTab::Overview.into(), cx);
    }

    /// Open a project directly on one page (the status bar's "Project settings").
    pub fn open_project_tab(&mut self, id: String, tab: ProjectPage, cx: &mut Context<Self>) {
        let tab = self.page_here(tab);
        self.others.close();
        self.open = Some(id);
        self.tab = tab;
        self.reorder = WriteStatus::default();
        self.environments = None;
        self.environments_error = None;
        if tab == ProjectPage::Tab(DetailTab::Environments) {
            self.load_environments(cx);
        }
        self.focus_requested = true;
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    /// Show the Environments page with a ledger already read, so a fixture
    /// example renders it without a control plane.
    #[doc(hidden)]
    pub fn show_environments(
        &mut self,
        project: String,
        ledger: EnvironmentLedger,
        cx: &mut Context<Self>,
    ) {
        self.open = Some(project);
        self.tab = ProjectPage::Tab(DetailTab::Environments);
        self.environments = Some(ledger);
        self.environments_error = None;
        cx.notify();
    }

    /// The project whose settings the Settings tab shows: the one in scope.
    pub fn set_scope(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        if self.open == project {
            return;
        }
        self.open = project;
        self.reorder = WriteStatus::default();
        self.environments = None;
        self.environments_error = None;
        if self.on(DetailTab::Environments) {
            self.load_environments(cx);
        }
        cx.notify();
    }

    /// Back to the portfolio.
    pub fn close_project(&mut self, cx: &mut Context<Self>) {
        self.show_home(Home::Portfolio, cx);
    }

    /// The project page's tabs the layout asks for. A selected tab that
    /// left them gives way to the first.
    pub fn set_tabs(&mut self, tabs: Vec<DetailTab>, cx: &mut Context<Self>) {
        if tabs == self.tabs || tabs.is_empty() {
            return;
        }
        self.tabs = tabs;
        if !sections::is_listed(self.tab, &self.tabs) {
            self.set_tab(sections::area_page(self.tab.area(), self.tab, &self.tabs), cx);
        }
        cx.notify();
    }

    pub fn with_other_tabs(mut self, others: OtherTabs) -> Self {
        self.others = others;
        self
    }

    pub fn with_trackers(mut self, trackers: TrackerPanels) -> Self {
        self.trackers = trackers;
        self
    }

    /// The tabs other plugins contribute, as the layout lists them.
    pub fn sync_other_tabs(&mut self, config: &WorkspaceConfig, cx: &mut Context<Self>) {
        // Not short-circuited: both follow the configuration.
        let (tabs, trackers) = (self.others.sync(config), self.trackers.sync(config));
        if tabs || trackers {
            cx.notify();
        }
    }

    /// `page` as this screen shows it: the settings pages belong to the
    /// Settings tab, so the project page shows the Overview for one.
    fn page_here(&self, page: ProjectPage) -> ProjectPage {
        if !self.settings_only && page.area() == Area::Settings {
            ProjectPage::default()
        } else {
            page
        }
    }

    fn set_tab(&mut self, tab: ProjectPage, cx: &mut Context<Self>) {
        let tab = self.page_here(tab);
        self.others.close();
        self.tab = tab;
        if tab == ProjectPage::Tab(DetailTab::Environments) {
            self.load_environments(cx);
        }
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    fn go(
        &mut self,
        handles: &'static str,
        project: Option<String>,
        workstream: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(ScreenEvent::Open {
            handles,
            project,
            workstream,
        });
    }

    /// The project dialog: create a project, or edit one's details or repositories.
    fn show_dialog(
        &mut self,
        mode: DialogMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (client, projects) = (self.client.clone(), self.projects.clone());
        let dialog = cx.new(|cx| ProjectDialog::new(client, projects, mode, window, cx));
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
            NewTaskEvent::Submitted => cx.notify(),
            NewTaskEvent::Created {
                project,
                workstream,
            } => {
                this.new_task = None;
                cx.emit(ScreenEvent::Refresh);
                if let Some(id) = workstream {
                    this.go(
                        show::ENGINEERING,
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
    /// The sidebar: what sits above every project (the Head of Product and
    /// the portfolio), then each project, which opens its page here.
    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let homes: Vec<autopilot_kit::sidebar::Row> = Home::ALL
            .iter()
            .map(|home| autopilot_kit::sidebar::Row {
                title: home.label().into(),
                sub: match home {
                    Home::HeadOfProduct => "Supervises every project".into(),
                    Home::Portfolio => {
                        format!("{} by stage", count_noun(self.projects.len(), "project")).into()
                    }
                },
                dot: None,
                ..Default::default()
            })
            .collect();
        let owner = cx.entity().downgrade();
        let across = autopilot_kit::sidebar::RowGroup {
            key: "projects-home".into(),
            label: "Across projects".into(),
            rows: Rc::new(homes),
            open: true,
            first: true,
            attention: false,
            selected: self
                .open
                .is_none()
                .then(|| Home::ALL.iter().position(|home| *home == self.home))
                .flatten(),
            empty: "".into(),
        }
        .render(|_, _, _| {}, {
            let owner = owner.clone();
            move |ix, _, cx| {
                if let Some(home) = Home::ALL.get(ix).copied() {
                    let _ = owner.update(cx, |this, cx| this.show_home(home, cx));
                }
            }
        });
        let rows = self
            .projects
            .iter()
            .map(|project| autopilot_kit::sidebar::Row {
                title: project.name.clone().into(),
                sub: project_line(project).into(),
                dot: None,
                ..Default::default()
            })
            .collect();
        let ids: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
        let toggle = owner.clone();
        let projects = autopilot_kit::sidebar::RowGroup {
            key: "projects-list".into(),
            label: "Projects".into(),
            rows: Rc::new(rows),
            open: self.pm_group_open,
            first: false,
            attention: false,
            selected: self
                .open
                .as_ref()
                .and_then(|open| self.projects.iter().position(|p| &p.id == open)),
            empty: if self.loaded {
                "No projects yet"
            } else {
                "Loading…"
            }
            .into(),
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
                    let _ = owner.update(cx, |this, cx| this.open_project(id.clone(), cx));
                }
            },
        );
        let head = div()
            .p(px(12.))
            .child(
                autopilot_ui::Button::new("projects-sidebar-new", "+ New project")
                    .primary()
                    .full_width()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_dialog(DialogMode::Create, window, cx)
                    })),
            )
            .into_any_element();
        screen::list_column(
            autopilot_shared::panel_sizes::panels::PROJECTS_LIST,
            head,
            vec![across, projects],
        ).into_any_element()
    }

    /// A project the state file or a link names that is not in the
    /// snapshot: removed, or no longer visible to this account.
    fn render_missing(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(empty(
                "This project is not available. It may have been removed, or this account no longer has access to it.",
            ))
            .child(div().flex().child(
                autopilot_ui::Button::new("project-missing-back", "‹ All projects").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.close_project(cx)),
                ),
            ))
            .into_any_element()
    }
}

/// A project's sidebar line: its stage and what is running.
fn project_line(project: &Project) -> String {
    let stage = Stage::of(project).label();
    match project.active_workstreams {
        0 => stage.to_owned(),
        n => format!("{stage} · {n} active"),
    }
}

impl Render for ProjectsScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.open.is_none() || !self.on(DetailTab::Integrations) {
            self.trackers.clear();
        }
        if std::mem::take(&mut self.focus_requested) {
            window.focus(&self.focus);
        }
        let project = self.open.clone().map(|id| self.project(&id).cloned());
        if self.settings_only {
            return self.render_settings_tab(project.flatten(), window, cx);
        }
        // The Head of Product fills the pane and scrolls inside its own
        // conversation; every other page scrolls as one.
        let page = match project {
            None if self.home == Home::HeadOfProduct => {
                if let Some(supervisor) = self.supervisor.clone() {
                    return self.frame(supervisor.into_any_element(), cx);
                }
                div().into_any_element()
            }
            _ if !self.loaded => div()
                .p(px(18.))
                .child(empty("Loading projects…"))
                .into_any_element(),
            Some(Some(project)) => self.render_detail(&project, cx),
            Some(None) => self.render_missing(cx),
            None => self.render_overview(window, cx),
        };
        let page = div()
            .id("projects-screen")
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(div().flex_none().child(page))
            .into_any_element();
        self.frame(page, cx)
    }
}

impl ProjectsScreen {
    /// The Settings tab: the settings of the project in scope, or a note
    /// when there is none to show.
    fn render_settings_tab(
        &mut self,
        project: Option<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let body = match project {
            _ if !self.loaded => empty("Loading projects…").into_any_element(),
            Some(project) => self.render_settings(&project, window, cx),
            None => empty("Pick a project to see its settings.").into_any_element(),
        };
        let page = div()
            .id("project-settings-screen")
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .child(div().px(px(18.)).pt(px(14.)).pb(px(22.)).child(body))
            .into_any_element();
        self.frame(page, cx)
    }

    /// The sidebar beside `page`, with the dialogs over both.
    fn frame(&self, page: AnyElement, cx: &mut Context<Self>) -> gpui::Div {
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
            .size_full()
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
                    .children((!self.settings_only).then(|| self.render_sidebar(cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .bg(color(theme().base.bg))
                            .child(page),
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
