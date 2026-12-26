use super::{AppWindow, KEY_CONTEXT};
use crate::shell::sidebar::{OnAction, Sidebar, SidebarAction};
use crate::shell::tree_bar::{CrumbRow, TreeBar};
use autopilot_kit::screen::Coalesced;
use autopilot_plugin::{intents, Intent};
use autopilot_shared::api::{ApiClient, ApiResult, Workstream};
use autopilot_shared::navigation::ALL_PROJECTS;
use autopilot_shared::pending::{self, Destination, Request, RequestPlace};
use autopilot_shared::planning::PlanningBreakout;
use autopilot_shared::present::project_tree::{self, RowKind, Section, Selected, Tree, TreeRow};
use autopilot_shared::present::{now_seconds, ProjectScope};
use autopilot_shared::shell::{self, AgentRef, Crumb, Page, Place, ShellKind, ShellTab};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::theme::{color, theme};
use gpui::{actions, div, prelude::*, AnyElement, App, Context, KeyBinding, ScrollHandle, Window};
use std::collections::HashMap;
use std::rc::Rc;

actions!(host, [NextRequest, SwitchShell]);

pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("cmd-shift-n", NextRequest, Some(KEY_CONTEXT))]
}

#[derive(Default)]
pub(super) struct TreeState {
    pending: Option<Vec<Request>>,
    pending_read: Coalesced,
    breakouts: HashMap<String, Vec<PlanningBreakout>>,
    archived: Option<Vec<Workstream>>,
    archived_read: Coalesced,
    reads: HashMap<(&'static str, String), Coalesced>,
    opened: Option<RequestPlace>,
    scroll: ScrollHandle,
}

impl AppWindow {
    pub(super) fn is_tree(&self) -> bool {
        self.saved.shell.kind == ShellKind::Tree
    }

    pub(super) fn switch_shell(&mut self, _: &SwitchShell, _: &mut Window, cx: &mut Context<Self>) {
        self.set_shell(self.saved.shell.kind.other(), cx);
    }

    pub(super) fn set_shell(&mut self, kind: ShellKind, cx: &mut Context<Self>) {
        self.saved.shell.kind = kind;
        self.workspace.update(cx, |app, cx| {
            app.shell = kind;
            cx.notify();
        });
        self.apply_layout(cx);
        self.load_tree(cx);
        self.save_state(cx);
        cx.notify();
    }

    pub(super) fn load_tree(&mut self, cx: &mut Context<Self>) {
        if !self.is_tree() {
            return;
        }
        self.load_pending(cx);
        for project in self.open.ids().to_vec() {
            self.load_breakouts(project, cx);
        }
        if self.archive_is_open() {
            self.load_archive(cx);
        }
    }

    pub(super) fn tree_on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        if !self.is_tree() {
            return;
        }
        match message {
            StreamMessage::Pending { project_id } => {
                self.load_pending(cx);
                self.load_project(project_id.clone(), cx);
            }
            StreamMessage::Activity { project_id } => self.load_project(project_id.clone(), cx),
            StreamMessage::Planning { project_id, .. } if self.open.contains(project_id) => self.load_breakouts(project_id.clone(), cx),
            StreamMessage::Workstream(workstream) if workstream.archived && self.archive_is_open() => self.load_archive(cx),
            _ => {}
        }
    }

    fn load_pending(&mut self, cx: &mut Context<Self>) {
        if !self.tree.pending_read.start() {
            return;
        }
        self.fetch(
            cx,
            |client| client.pending(),
            |this, result, cx| {
                if let Ok(pending) = result {
                    this.tree.pending = Some(pending);
                }
                if this.tree.pending_read.finish() {
                    this.load_pending(cx);
                }
            },
        );
    }

    fn read_project<T: Send + 'static>(
        &mut self,
        what: &'static str,
        project: String,
        cx: &mut Context<Self>,
        request: impl Fn(&ApiClient, &str) -> ApiResult<T> + Copy + Send + 'static,
        apply: impl Fn(&mut Self, String, T, &mut Context<Self>) + Copy + 'static,
    ) {
        let key = (what, project.clone());
        if !self.tree.reads.entry(key.clone()).or_default().start() {
            return;
        }
        let id = project.clone();
        self.fetch(
            cx,
            move |client| request(&client, &id),
            move |this, result, cx| {
                if let Ok(value) = result {
                    apply(this, project.clone(), value, cx);
                }
                if this.tree.reads.entry(key).or_default().finish() {
                    this.read_project(what, project, cx, request, apply);
                }
            },
        );
    }

    pub(super) fn load_breakouts(&mut self, project: String, cx: &mut Context<Self>) {
        self.read_project(
            "planning",
            project,
            cx,
            |client, id| client.planning(id),
            |this, project, overview, _| {
                this.tree.breakouts.insert(project, overview.breakouts);
            },
        );
    }

    fn load_project(&mut self, project: String, cx: &mut Context<Self>) {
        self.read_project(
            "project",
            project,
            cx,
            |client, id| client.project(id),
            |this, project, found, cx| {
                let Some(found) = found else { return };
                this.workspace.update(cx, |app, cx| {
                    if let Some(held) = app.projects.iter_mut().find(|held| held.id == project) {
                        *held = found;
                        cx.notify();
                    }
                });
            },
        );
    }

    fn archive_is_open(&self) -> bool {
        self.open.ids().iter().any(|project| project_tree::is_open(&self.saved.shell.folds, &Section::Archived.fold(project), false))
    }

    fn load_archive(&mut self, cx: &mut Context<Self>) {
        if !self.tree.archived_read.start() {
            return;
        }
        self.fetch(
            cx,
            |client| client.workstreams(true),
            |this, result, cx| {
                match result {
                    Ok(archived) => this.tree.archived = Some(archived),
                    Err(error) => this.note = Some(format!("Could not load the archive: {error}")),
                }
                if this.tree.archived_read.finish() {
                    this.load_archive(cx);
                }
            },
        );
    }

    fn place(&self, cx: &App) -> Place {
        self.active_view().map(|view| view.place(cx)).unwrap_or_default()
    }

    fn tree_rows(&self, cx: &App) -> Vec<TreeRow> {
        let app = self.app(cx);
        let agent = app.scope.project_id().and_then(|_| self.place(cx).agent);
        let opened = self.tree.opened.as_ref().map(|place| place.id.as_str());
        let request = project_tree::open_request(self.tree.pending.as_deref().unwrap_or_default(), opened, agent.as_ref());
        let tasks = self.tasks.borrow();
        Tree {
            projects: self.open.projects(&app.projects),
            workstreams: &app.workstreams,
            archived: self.tree.archived.as_deref(),
            breakouts: &self.tree.breakouts,
            pending: self.tree.pending.as_deref(),
            folds: &self.saved.shell.folds,
            selected: Selected { project: app.scope.project_id(), agent, request },
            ticket: &|id| tasks.get(id)?.identifier.clone(),
            now: now_seconds(),
        }
        .rows()
    }

    pub(super) fn step_tree(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let action = project_tree::step(&self.tree_rows(cx), delta).filter(|row| !row.selected).and_then(|row| match &row.kind {
            RowKind::Project { .. } => Some(SidebarAction::Project(row.project.clone())),
            RowKind::Request { id, .. } => Some(SidebarAction::Request(id.clone())),
            RowKind::Agent { agent, .. } => Some(SidebarAction::Agent(row.project.clone(), agent.clone())),
            _ => None,
        });
        if let Some(action) = action {
            self.on_sidebar(action, window, cx);
        }
    }

    pub(super) fn next_request(&mut self, _: &NextRequest, window: &mut Window, cx: &mut Context<Self>) {
        let feed = self.tree.pending.as_deref().unwrap_or_default();
        if let Some(request) = pending::next(feed, self.tree.opened.as_ref()).cloned() {
            self.open_request(&request, window, cx);
        }
    }

    fn open_request(&mut self, request: &Request, window: &mut Window, cx: &mut Context<Self>) {
        let intent = match request.destination() {
            Destination::Workstream(id) => Intent::new(intents::WORKSTREAM_OPEN).with("id", id),
            Destination::Conversation(id) => Intent::new(intents::PM_OPEN).with("conversation", id),
            Destination::Design(id) => Intent::new(intents::DESIGN_TASK_OPEN).with("id", id),
            Destination::Ticket(id) => Intent::new(intents::TASK_OPEN).with("id", id).with(intents::TASK_PAGE, true),
            Destination::ProjectManager => Intent::new(intents::PM_OPEN),
        };
        self.tree.opened = Some(request.place());
        self.open_in(intent, &request.project_id, window, cx);
    }

    fn open_in(&mut self, intent: Intent, project: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(intent.in_project(project), window, cx);
    }

    fn fold(&mut self, key: String, open: bool, cx: &mut Context<Self>) {
        self.saved.shell.folds.insert(key, open);
        if self.archive_is_open() && self.tree.archived.is_none() {
            self.load_archive(cx);
        }
        self.save_state(cx);
        cx.notify();
    }

    fn on_sidebar(&mut self, action: SidebarAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            SidebarAction::AllProjects => self.select_scope(ProjectScope::All, window, cx),
            SidebarAction::Search => self.open_palette(window, cx),
            SidebarAction::Next => self.next_request(&NextRequest, window, cx),
            SidebarAction::CollapseAll => {
                project_tree::collapse_all(&mut self.saved.shell.folds, self.open.ids());
                self.save_state(cx);
                cx.notify();
            }
            SidebarAction::Elsewhere => {
                let feed = self.tree.pending.as_deref().unwrap_or_default();
                let oldest = project_tree::elsewhere(feed, self.open.ids()).first().map(|request| (*request).clone());
                if let Some(request) = oldest {
                    self.open_request(&request, window, cx);
                }
            }
            SidebarAction::Project(id) => {
                self.tree.opened = None;
                self.open_in(Intent::new(intents::PM_OPEN), &id, window, cx);
            }
            SidebarAction::Close(id) => self.request_close(id, cx),
            SidebarAction::Request(id) => {
                let found = self.tree.pending.iter().flatten().find(|request| request.id == id).cloned();
                if let Some(request) = found {
                    self.open_request(&request, window, cx);
                }
            }
            SidebarAction::Agent(project, agent) => {
                self.tree.opened = None;
                let intent = match agent {
                    AgentRef::Workstream(id) => Intent::new(intents::WORKSTREAM_OPEN).with("id", id),
                    AgentRef::Breakout(id) => Intent::new(intents::PM_OPEN).with("conversation", id),
                };
                self.open_in(intent, &project, window, cx);
            }
            SidebarAction::Fold(key, open) => self.fold(key, open, cx),
        }
    }

    pub(super) fn shell_tabs(&self, cx: &App) -> Vec<ShellTab> {
        let app = self.app(cx);
        match app.scope.project_id() {
            Some(project) => shell::tabs(self.workflows.get(project), &app.config, intents::PM_OPEN),
            None => Vec::new(),
        }
    }

    fn show_tab(&mut self, tab: &ShellTab, window: &mut Window, cx: &mut Context<Self>) {
        let id = tab.view.id().to_owned();
        self.show_view(&id, window, cx);
        if let Some(page) = tab.page {
            let intent = if page == shell::BOARD { intents::BOARD_OPEN } else { intents::PM_OPEN };
            self.tell_active(Intent::new(intent), window, cx);
        }
        self.save_state(cx);
        cx.notify();
    }

    fn show_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.opened = None;
        if let Some(tab) = self.shell_tabs(cx).into_iter().next() {
            self.show_tab(&tab, window, cx);
        }
    }

    pub(super) fn render_tree(&self, cx: &mut Context<Self>) -> Sidebar {
        let rows = self.tree_rows(cx);
        let view = cx.entity().downgrade();
        let on: OnAction = Rc::new(move |action, window, cx| {
            let _ = view.update(cx, |this, cx| this.on_sidebar(action, window, cx));
        });
        let open = self.open.ids();
        Sidebar {
            rows,
            projects: open.len(),
            any_open: project_tree::any_open(&self.saved.shell.folds, open),
            pending: self.tree.pending.as_ref().map(Vec::len),
            elsewhere: project_tree::elsewhere(self.tree.pending.as_deref().unwrap_or_default(), open).len(),
            all_projects: self.app(cx).scope == ProjectScope::All,
            scroll: self.tree.scroll.clone(),
            open_project: self.switcher.clone().into_any_element(),
            on,
        }
    }

    pub(super) fn render_tree_bar(&self, cx: &mut Context<Self>) -> TreeBar {
        let tabs = self.shell_tabs(cx);
        let selected = shell::selected_tab(&tabs, &self.active, &self.place(cx));
        let title = self.app(cx).scope_project().map_or(ALL_PROJECTS.to_owned(), |project| project.name.clone());
        let titles = tabs.iter().map(|tab| tab.title.clone().into()).collect();
        let (view, settings) = (cx.entity().downgrade(), cx.entity().downgrade());
        TreeBar {
            title: title.into(),
            tabs: titles,
            selected,
            on_tab: Rc::new(move |ix, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(tab) = tabs.get(ix) {
                        this.show_tab(tab, window, cx);
                    }
                });
            }),
            on_settings: Rc::new(move |window, cx| {
                let _ = settings.update(cx, |this, cx| this.open_preferences(window, cx));
            }),
            capture: self.capture_trigger(cx).into_any_element(),
        }
    }

    fn render_crumb(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tabs = self.shell_tabs(cx);
        let title = self.nav_title(cx);
        let crumb: Crumb = shell::crumb(&tabs, &self.active, &title, &self.place(cx))?;
        let manager = tabs.first()?.view.id().to_owned();
        let project = self.app(cx).scope.project_id()?;
        let mut pages: Vec<Page> = self.views.get(&manager).map(|open| open.view.place(cx).pages).unwrap_or_default();
        let own = pages.len();
        pages.extend(shell::untabbed(self.workflows.get(project), &self.app(cx).config, &tabs));
        let targets = pages.clone();
        let on_manager = self.active == manager;
        let actions = match self.views.get(&self.active) {
            Some(open) if on_manager => open.view.actions(cx),
            _ => Vec::new(),
        };
        let (back, view) = (cx.entity().downgrade(), cx.entity().downgrade());
        let row = CrumbRow {
            crumb,
            pages,
            on_back: Rc::new(move |window, cx| {
                let _ = back.update(cx, |this, cx| this.show_manager(window, cx));
            }),
            on_page: Rc::new(move |ix, window, cx| {
                let Some(page) = targets.get(ix).cloned() else { return };
                let manager = manager.clone();
                let _ = view.update(cx, |this, cx| {
                    if ix < own {
                        this.show_view(&manager, window, cx);
                        this.tell_active(Intent::new(intents::TAB_SHOW).with("tab", page.key), window, cx);
                    } else {
                        this.show_view(&page.key, window, cx);
                    }
                    cx.notify();
                });
            }),
            actions,
        };
        Some(row.into_any_element())
    }

    pub(super) fn render_tree_layout(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(self.render_tree(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(color(theme().base.bg))
                    .child(self.render_tree_bar(cx))
                    .children(self.render_crumb(cx))
                    .child(div().flex_1().min_h_0().flex().flex_col().overflow_hidden().children(self.active_view().map(|view| view.element()))),
            )
            .into_any_element()
    }

    pub(super) fn ensure_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_tree() {
            return;
        }
        if let Some(tab) = self.shell_tabs(cx).into_iter().next() {
            self.ensure_view(&tab.view.entry, window, cx);
        }
    }
}
