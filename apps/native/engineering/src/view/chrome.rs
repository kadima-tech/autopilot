//! The engineering screen's shell: what the top bar, sidebar and status bar
//! show, and what their controls do. Rendering lives in `crate::shell`.

use super::{
    EngineeringView, ImportProjects, PendingClose, ShowDesign, ShowEngineering, ShowPlanning,
    ShowProjects,
};
use crate::design::DesignScreen;
use crate::planning::PlanningScreen;
use crate::projects::ProjectsScreen;
use crate::screen::ScreenEvent;
use crate::shell::nav::{self, RowRef, HARNESSES, RUNTIMES};
use crate::shell::sidebar::{Group, Row};
use crate::shell::{OpenTab, Sidebar, StatusBar, TopBar, TopBarActions};
use crate::usage::{UsageEvent, UsagePanel};
use autopilot_shared::api::Workstream;
use autopilot_shared::design::DesignTab;
use autopilot_shared::harness::HarnessPolicy;
use autopilot_shared::usage::ActiveHarness;
use autopilot_shared::planning::PlanningTab;
use autopilot_shared::present::{
    self, close_guard, harness_rows, project_filter, runtimes_online, sidebar_groups, GroupKey,
    ProjectFilters, ProjectScope, SidebarGroup,
};
use autopilot_shared::projects::DetailTab;
use autopilot_shared::surface::Screen;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{list, Button, Dialog, DotTone, Tag};
use gpui::{
    div, prelude::*, AnyElement, App, AppContext, Context, Entity, IntoElement, SharedString,
    Window,
};
use std::rc::Rc;
use std::time::Duration;

/// Runtimes and harnesses change rarely and have no stream message of their own.
const MACHINES_POLL: Duration = Duration::from_secs(30);

impl EngineeringView {
    pub(super) fn group_open(&self, key: &str) -> bool {
        nav::is_open(key, &self.groups)
    }

    fn visible(&self) -> Vec<Workstream> {
        project_filter(
            &self.workstreams,
            &self.project_order,
            &ProjectFilters::default(),
            &self.scope,
        )
        .into_iter()
        .cloned()
        .collect()
    }

    fn sidebar_groups<'a>(
        &self,
        visible: &'a [Workstream],
        archived: &'a [Workstream],
    ) -> Vec<SidebarGroup<'a>> {
        sidebar_groups(visible, archived, self.scope.project_id())
    }

    fn navigable_rows(&self) -> Vec<RowRef> {
        let visible = self.visible();
        let archived = self.archived.clone().unwrap_or_default();
        let groups = self.sidebar_groups(&visible, &archived);
        nav::navigable(&groups, |key| self.group_open(key.key()))
    }

    pub(super) fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.screen != Screen::Engineering {
            return;
        }
        let rows = self.navigable_rows();
        let current = nav::current_row(&rows, self.row_cursor, self.selected.as_deref());
        if let Some(next) = list::step(current, delta, rows.len()) {
            self.select_row(&rows, next, cx);
        }
    }

    fn select_row(&mut self, rows: &[RowRef], ix: usize, cx: &mut Context<Self>) {
        let Some(row) = rows.get(ix) else { return };
        self.row_cursor = Some(ix);
        let id = row.workstream_id.clone();
        if !self.workstreams.iter().any(|ws| ws.id == id) {
            if let Some(ws) = self.archived.iter().flatten().find(|ws| ws.id == id) {
                self.workstreams.push(ws.clone());
            }
        }
        self.select(id, cx);
        cx.notify();
    }

    fn toggle_group(&mut self, key: &str, open: bool, cx: &mut Context<Self>) {
        self.groups.insert(key.to_owned(), open);
        if key == GroupKey::Archived.key() && open && self.archived.is_none() {
            self.load_archived(cx);
        }
        self.save_state(cx);
        cx.notify();
    }

    pub(super) fn set_scope(&mut self, scope: ProjectScope, cx: &mut Context<Self>) {
        // Any explicit navigation to a project opens its tab: the palette, a
        // deep link, a workstream, a capture note and the switcher all come
        // through here.
        if let ProjectScope::Project(id) = &scope {
            if self.project_order.iter().any(|project| &project.id == id) {
                self.open.open(id.clone());
            }
        }
        self.scope = scope;
        self.row_cursor = None;
        self.sync_screens(cx);
        self.save_state(cx);
        cx.notify();
    }

    /// Give the open screens the projects and the selected project tab.
    pub(super) fn sync_screens(&mut self, cx: &mut Context<Self>) {
        let projects = self.project_order.clone();
        self.catalog
            .update(cx, |catalog, cx| catalog.set_projects(&projects, cx));
        if let Some(runtimes) = &self.settings_screen {
            let latest = self.runtimes.clone();
            let harnesses = self.harnesses.clone();
            runtimes.update(cx, |screen, cx| screen.set_data(latest, harnesses, cx));
        }
        let project = self.scope.project_id().map(str::to_owned);
        if let Some(planning) = &self.planning {
            let projects = present::filter_projects(
                &self.project_order,
                &ProjectFilters::default(),
                &self.workstreams,
            )
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
            let project = project.clone();
            planning.update(cx, |screen, cx| screen.set_projects(projects, project, cx));
        }
        self.sync_workers(cx);
        if let Some(design) = &self.design {
            let projects = self.project_order.clone();
            design.update(cx, |screen, cx| {
                screen.set_projects(projects);
                screen.set_project(project, cx)
            });
        }
        self.sync_overlays(cx);
        let (switcher_projects, switcher_open) =
            (self.project_order.clone(), self.open.ids().to_vec());
        self.switcher.update(cx, |switcher, cx| {
            switcher.set_data(switcher_projects, switcher_open, cx)
        });
        if let (Some(screen), true) = (&self.portfolio, self.loaded) {
            let data = (
                self.project_order.clone(),
                self.workstreams.clone(),
                self.harnesses.clone(),
                self.providers.clone(),
            );
            screen.update(cx, |screen, cx| {
                let (projects, workstreams, harnesses, providers) = data;
                screen.set_data(projects, workstreams, harnesses, providers, cx)
            });
        }

        // The status bar and its inspector share one reading of the scope,
        // detected harnesses and the harness/model the current run used.
        let project = self.scope.project_id().map(str::to_owned);
        let project_name = project
            .as_deref()
            .and_then(|id| self.projects.get(id))
            .map(|project| project.name.clone());
        let harnesses = self.harnesses.clone();
        let active = self.active_harness(cx);
        self.usage.update(cx, |usage, cx| {
            usage.set_context(project, project_name, harnesses, active, cx)
        });
    }

    /// The harness the current context runs (or will run) with: the selected
    /// workstream's latest run first, then the project's chosen default. No
    /// choice means automatic routing, which the status bar labels as such.
    /// On Planning and Design, the open chat's last turn comes first.
    fn active_harness(&self, cx: &App) -> ActiveHarness {
        let turn = match self.screen {
            Screen::Planning => self.planning.as_ref().and_then(|p| p.read(cx).chat_turn(cx)),
            Screen::Design => self.design.as_ref().and_then(|d| d.read(cx).chat_turn(cx)),
            _ => None,
        };
        if let Some(turn) = turn.filter(|turn| !turn.adapter.is_empty()) {
            return ActiveHarness {
                profile: Some(turn.profile_id.clone()),
                adapter: Some(turn.adapter),
                model: Some(turn.model),
            };
        }
        if self.screen == Screen::Engineering {
            if let Some(run) = self.selected_workstream().and_then(|ws| ws.latest_run.as_ref()) {
                if !run.adapter.is_empty() {
                    return ActiveHarness {
                        adapter: Some(run.adapter.clone()),
                        profile: run.profile_id.clone(),
                        model: run.model.clone(),
                    };
                }
            }
        }
        if let Some(project) = self.scope.project_id().and_then(|id| self.projects.get(id)) {
            let policy = HarnessPolicy::read(&project.configuration);
            if let Some(adapter) = policy.default_harness.clone() {
                return ActiveHarness {
                    profile: policy.account(&adapter).map(|p| Some(p.to_owned())),
                    model: policy.model(&adapter),
                    adapter: Some(adapter),
                };
            }
        }
        ActiveHarness::default()
    }

    pub(crate) fn open_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_screens(cx);
        self.usage.update(cx, |usage, cx| usage.open(window, cx));
    }

    pub(super) fn on_usage_event(
        &mut self,
        _: Entity<UsagePanel>,
        event: &UsageEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            UsageEvent::Settings { project_id } => {
                self.navigate(Screen::Projects, cx);
                match project_id {
                    Some(id) => {
                        self.set_scope(ProjectScope::Project(id.clone()), cx);
                        if let Some(portfolio) = &self.portfolio {
                            portfolio.update(cx, |screen, cx| {
                                screen.open_project_tab(id.clone(), DetailTab::Harnesses, cx)
                            });
                        }
                    }
                    None => {
                        if let Some(portfolio) = &self.portfolio {
                            portfolio.update(cx, |screen, cx| screen.close_project(cx));
                        }
                    }
                }
                self.usage.update(cx, |usage, cx| usage.dismiss(cx));
            }
            UsageEvent::Refresh => {
                self.load_machines(cx);
                self.usage.update(cx, |usage, cx| usage.refresh(cx));
            }
        }
    }

    /// Give Planning the workstreams for its active-work panel.
    pub(super) fn sync_workers(&mut self, cx: &mut Context<Self>) {
        if let Some(planning) = &self.planning {
            let workstreams = self.workstreams.clone();
            planning.update(cx, |screen, cx| screen.set_workstreams(workstreams, cx));
        }
    }

    /// Show a native screen in this window, creating it the first time.
    /// The Settings entity, created once and kept in step by `sync_screens`.
    fn settings_entity(&mut self, cx: &mut Context<Self>) -> Entity<crate::settings::SettingsScreen> {
        if let Some(entity) = &self.settings_screen {
            return entity.clone();
        }
        let client = self.client.clone();
        let runtimes = self.runtimes.clone();
        let harnesses = self.harnesses.clone();
        let entity = cx.new(|cx| crate::settings::SettingsScreen::new(client, runtimes, harnesses, cx));
        self._screens.push(cx.subscribe(&entity, Self::on_screen_event));
        self.settings_screen = Some(entity.clone());
        entity
    }

    /// Open the Preferences window (or bring it forward).
    pub fn open_preferences(&mut self, cx: &mut Context<Self>) {
        let screen = self.settings_entity(cx);
        self.preferences = crate::preferences::open(self.preferences.take(), screen, cx);
    }

    pub(super) fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        match screen {
            Screen::Planning if self.planning.is_none() => {
                let (client, links) = (self.client.clone(), self.links.clone());
                let remembered = self.saved.planning_conversations.clone();
                let tab = PlanningTab::parse(self.saved.planning_tab.as_deref());
                let hidden = self.saved.planning_context_hidden;
                let board = self.saved.planning_board.clone();
                let entity = cx.new(|cx| {
                    PlanningScreen::new(client, links, remembered, tab, hidden, cx)
                        .with_board_filters(board, cx)
                });
                self._screens
                    .push(cx.subscribe(&entity, Self::on_screen_event));
                self.planning = Some(entity);
            }
            Screen::Design if self.design.is_none() => {
                let (client, links) = (self.client.clone(), self.links.clone());
                let selected = self.saved.design_task_id.clone();
                let tab = DesignTab::parse(self.saved.design_tab.as_deref());
                let entity = cx.new(|cx| DesignScreen::new(client, links, selected, tab, cx));
                self._screens
                    .push(cx.subscribe(&entity, Self::on_screen_event));
                self.design = Some(entity);
            }
            Screen::Projects if self.portfolio.is_none() => {
                let client = self.client.clone();
                let open = self.saved.project_detail_id.clone();
                let tab = self.saved.project_tab.as_deref().and_then(DetailTab::parse);
                let entity = cx.new(|cx| ProjectsScreen::new(client, open, tab, cx));
                self._screens
                    .push(cx.subscribe(&entity, Self::on_screen_event));
                self.portfolio = Some(entity);
            }
            Screen::Settings => {
                // Settings lives in its own window; the main window stays put.
                self.open_preferences(cx);
                return;
            }
            _ => {}
        }
        self.screen = screen;
        self.note = None;
        self.sync_screens(cx);
        self.save_state(cx);
        cx.notify();
    }

    fn on_screen_event<E>(&mut self, _: Entity<E>, event: &ScreenEvent, cx: &mut Context<Self>) {
        match event {
            ScreenEvent::PickProject(id) => self.set_scope(ProjectScope::Project(id.clone()), cx),
            ScreenEvent::OpenPm {
                project,
                conversation,
            } => {
                self.set_scope(ProjectScope::Project(project.clone()), cx);
                self.navigate(Screen::Planning, cx);
                if let Some(planning) = &self.planning {
                    planning.update(cx, |screen, cx| screen.show_pm(conversation.clone(), cx));
                }
            }
            ScreenEvent::OpenSupervisor => {
                self.set_scope(ProjectScope::All, cx);
                self.navigate(Screen::Planning, cx);
            }
            ScreenEvent::OpenBoard(id) => {
                self.set_scope(ProjectScope::Project(id.clone()), cx);
                self.navigate(Screen::Planning, cx);
                if let Some(planning) = &self.planning {
                    planning.update(cx, |screen, cx| screen.show_board(cx));
                }
            }
            ScreenEvent::Changed => self.save_state(cx),
            ScreenEvent::Refresh => {
                self.load_snapshot(cx);
                self.load_machines(cx);
                self.load_providers(cx);
            }
            ScreenEvent::Open {
                screen,
                project,
                workstream,
            } => {
                if let Some(id) = project {
                    self.set_scope(ProjectScope::Project(id.clone()), cx);
                }
                self.navigate(*screen, cx);
                if let Some(id) = workstream {
                    self.select(id.clone(), cx);
                }
            }
            ScreenEvent::OpenWorkstream(id) => {
                self.show_screen(Screen::Engineering, cx);
                self.select(id.clone(), cx);
            }
        }
    }

    pub(super) fn load_archived(&mut self, cx: &mut Context<Self>) {
        if self.archived_loading {
            return;
        }
        self.archived_loading = true;
        self.fetch(
            cx,
            |client| client.workstreams(true),
            |this, result, _| {
                this.archived_loading = false;
                match result {
                    Ok(list) => this.archived = Some(list),
                    Err(error) => this.note = Some(format!("Could not load the archive: {error}")),
                }
            },
        );
    }

    pub(super) fn load_machines(&mut self, cx: &mut Context<Self>) {
        self.catalog.update(cx, |catalog, cx| catalog.reload(cx));
    }

    pub(super) fn poll_machines(&mut self, cx: &mut Context<Self>) {
        self.load_machines(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MACHINES_POLL).await;
            let _ = this.update(cx, |this, cx| this.poll_machines(cx));
        })
        .detach();
    }

    pub(super) fn navigate(&mut self, screen: Screen, cx: &mut Context<Self>) {
        if screen != self.screen {
            self.show_screen(screen, cx);
        }
    }

    pub(super) fn show_engineering(
        &mut self,
        _: &ShowEngineering,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Screen::Engineering, cx);
    }

    pub(super) fn show_planning(
        &mut self,
        _: &ShowPlanning,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Screen::Planning, cx);
    }

    pub(super) fn show_projects(
        &mut self,
        _: &ShowProjects,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Screen::Projects, cx);
    }

    pub(super) fn show_design(&mut self, _: &ShowDesign, _: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Screen::Design, cx);
    }

    /// The Projects screen's "Import from Conductor" dialog, from any screen.
    pub(super) fn import_projects(
        &mut self,
        _: &ImportProjects,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Screen::Projects, cx);
        if let Some(portfolio) = &self.portfolio {
            portfolio.update(cx, |screen, cx| screen.show_import(cx));
        }
    }

    pub(super) fn render_top_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> TopBar {
        let tabs: Vec<OpenTab> = self
            .open
            .projects(&self.project_order)
            .into_iter()
            .map(|project| OpenTab {
                id: project.id.clone().into(),
                label: project.name.clone().into(),
                running: close_guard(project, &self.workstreams).blocks(),
            })
            .collect();
        let selected = self
            .scope
            .project_id()
            .map(|id| SharedString::from(id.to_owned()));
        let this = cx.entity().downgrade();
        let close = cx.entity().downgrade();
        let switcher = self.switcher.clone();
        let view = cx.entity().downgrade();
        let mut bar = TopBar::new(
            tabs,
            selected,
            self.screen,
            crate::shell::top_bar::tab_capacity(f32::from(window.viewport_size().width)),
            TopBarActions {
                on_project: Rc::new(move |id, _, cx| {
                    let scope = id.map(ProjectScope::Project).unwrap_or(ProjectScope::All);
                    let _ = this.update(cx, |this, cx| this.set_scope(scope, cx));
                }),
                on_close: Rc::new(move |id, _, cx| {
                    let _ = close.update(cx, |this, cx| this.request_close(id, cx));
                }),
                on_open: Rc::new(move |window, cx| {
                    switcher.update(cx, |switcher, cx| switcher.open_panel(window, cx));
                }),
                on_view: Rc::new(move |screen, _, cx| {
                    let _ = view.update(cx, |this, cx| this.navigate(screen, cx));
                }),
            },
        )
        .switcher(self.switcher.clone());
        // Every run states how it pays before it spends. The chip is the same
        // label the run row stores, so a subscription run is never silent.
        if let Some(chip) = self.billing_chip() {
            bar = bar.trailing(chip);
        }
        bar.trailing(self.capture_trigger(cx))
    }

    /// The selected workstream's last recorded billing label.
    fn billing_chip(&self) -> Option<AnyElement> {
        let run = self.selected_workstream()?.latest_run.as_ref()?;
        Some(
            Tag::new(run.billing_label())
                .into_any_element(),
        )
    }

    /// Close a tab, or hold the close back when the project has running or
    /// unknown work.
    pub(super) fn request_close(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.open.contains(&id) {
            return;
        }
        let Some(project) = self.projects.get(&id).cloned() else {
            // The project vanished from the catalog; there is no work here to
            // guard, and the tab is stale.
            self.close_project(&id, cx);
            return;
        };
        let guard = close_guard(&project, &self.workstreams);
        if guard.blocks() {
            self.pending_close = Some(PendingClose {
                project_id: id,
                project_name: project.name,
                guard,
            });
            cx.notify();
        } else {
            self.close_project(&id, cx);
        }
    }

    /// Remove a tab. This edits navigation state only; no project command runs
    /// and no work is stopped, archived or cancelled.
    pub(super) fn close_project(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.open.close(id) {
            return;
        }
        self.pending_close = None;
        if self.scope.project_id() == Some(id) {
            self.scope = ProjectScope::All;
            self.row_cursor = None;
        }
        self.sync_screens(cx);
        self.save_state(cx);
        cx.notify();
    }

    /// The warning shown when a running project's tab is closed.
    pub(super) fn render_close_guard(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.pending_close.as_ref()?;
        let message = pending.guard.message(&pending.project_name);
        let keep = Button::new("close-tab-keep", "Keep tab open").on_click(cx.listener(
            |this, _: &gpui::ClickEvent, _, cx| {
                this.pending_close = None;
                cx.notify();
            },
        ));
        let close = Button::new("close-tab-anyway", "Close tab anyway")
            .danger()
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                if let Some(id) = this.pending_close.as_ref().map(|p| p.project_id.clone()) {
                    this.close_project(&id, cx);
                }
            }));
        let dialog = Dialog::new("close-project-tab", "Close this project tab?")
            .width(520.)
            .on_close(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.pending_close = None;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(text::body())
                    .text_color(color(theme().base.dim))
                    .child(message),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(theme().base.faint))
                    .child(
                        "Closing only removes the tab. The project and its work stay reachable from Open project, All Work and the overflow menu.",
                    ),
            )
            .footer(keep)
            .footer(close);
        Some(dialog.into_any_element())
    }

    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> Sidebar {
        let visible = self.visible();
        let archived = self.archived.clone().unwrap_or_default();
        let groups = self.sidebar_groups(&visible, &archived);
        let rows = nav::navigable(&groups, |key| self.group_open(key.key()));
        let current = nav::current_row(&rows, self.row_cursor, self.selected.as_deref());
        let project_name = |id: &str| {
            self.projects
                .get(id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "—".to_owned())
        };

        let mut offset = 0;
        let models: Vec<Group> = groups
            .iter()
            .map(|group| {
                let open = self.group_open(group.key.key());
                let rows: Vec<Row> = group
                    .rows
                    .iter()
                    .map(|row| Row {
                        title: row.title().to_owned().into(),
                        sub: row.sub(group.key, project_name).into(),
                        dot: row_dot(group.key, row.workstream, row.attention),
                    })
                    .collect();
                let selected = current
                    .filter(|ix| open && (offset..offset + rows.len()).contains(ix))
                    .map(|ix| ix - offset);
                let model = Group {
                    key: group.key,
                    open,
                    selected,
                    offset,
                    loading: group.key == GroupKey::Archived && self.archived_loading,
                    rows: Rc::new(rows),
                };
                if open {
                    offset += model.rows.len();
                }
                model
            })
            .collect();

        let (harnesses, instances, sign_in) = harness_rows(&self.harnesses);
        let (toggle, select) = (cx.entity().downgrade(), cx.entity().downgrade());
        let (search, new_task) = (cx.entity().downgrade(), cx.entity().downgrade());
        Sidebar {
            on_search: Rc::new(move |window, cx| {
                let _ = search.update(cx, |this, cx| this.open_palette(window, cx));
            }),
            on_new_task: Rc::new(move |window, cx| {
                let _ = new_task.update(cx, |this, cx| this.open_new_task(window, cx));
            }),
            groups: models,
            runtimes: self.runtimes.clone(),
            runtimes_open: self.group_open(RUNTIMES),
            harnesses,
            harness_instances: instances,
            harness_sign_in: sign_in,
            harnesses_open: self.group_open(HARNESSES),
            on_toggle: Rc::new(move |key, open, _, cx| {
                let _ = toggle.update(cx, |this, cx| this.toggle_group(key, open, cx));
            }),
            on_select: Rc::new(move |ix, window, cx| {
                let _ = select.update(cx, |this, cx| {
                    let rows = this.navigable_rows();
                    this.select_row(&rows, ix, cx);
                    window.focus(&this.focus);
                });
            }),
        }
    }

    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> StatusBar {
        let view = cx.entity().downgrade();
        let report =
            crate::bug_report::trigger(self.bug_report.read(cx).preparing(), move |window, cx| {
                let _ = view.update(cx, |view, cx| view.report_bug(window, cx));
            });
        let harness = crate::usage::harness_segment(&self.harnesses, &self.active_harness(cx));
        let usage = self.usage.read(cx).usage_segment();
        let harness_press = {
            let view = cx.entity().downgrade();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |view, cx| view.open_usage(window, cx));
            })
        };
        let usage_press = {
            let view = cx.entity().downgrade();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |view, cx| view.open_usage(window, cx));
            })
        };
        StatusBar {
            report: Some(report),
            connection: self.connection.clone(),
            cursor: self.cursor,
            runtimes: runtimes_online(&self.runtimes),
            workstreams: self.visible().len(),
            origin: self.client.base().to_owned().into(),
            note: self.note.clone().map(Into::into),
            harness: Some(harness),
            usage,
            on_harness: Some(harness_press),
            on_usage: Some(usage_press),
        }
    }
}

/// The dot the web draws before a row: green while running or merged, the
/// attention tone for an item that needs the user.
fn row_dot(
    key: GroupKey,
    ws: &Workstream,
    attention: Option<&autopilot_shared::api::Attention>,
) -> Option<DotTone> {
    match key {
        GroupKey::NeedsAction => Some(match attention {
            Some(item) if item.severity == "urgent" => DotTone::Error,
            _ => DotTone::Warning,
        }),
        GroupKey::Running => Some(DotTone::Live),
        GroupKey::Recent => Some(if ws.status == "done" {
            DotTone::Live
        } else {
            DotTone::Idle
        }),
        GroupKey::Ready => Some(DotTone::Accent),
        GroupKey::Backlog | GroupKey::Queued | GroupKey::Archived => Some(DotTone::Idle),
    }
}
