//! The engineering screen: workstream list + workstream detail.
//!
//! Data comes from the same endpoints and SSE stream the control plane serves.
//! Every network call runs on GPUI's background executor; results are applied
//! on the UI thread through `WeakEntity::update`. Writes are `/api/commands`
//! calls; their effect arrives through the stream, never optimistically.

mod capture;
mod chrome;
mod data;
mod detail;
mod fork;
mod report;
mod search;
mod switcher;
mod task_links;

pub use search::{bindings as search_bindings, NewTask, OpenSearch};
pub use switcher::bindings as switcher_bindings;

use crate::bug_report::BugReporter;
use crate::capture::CaptureCenter;
use crate::control;
use crate::design::DesignScreen;
use crate::planning::PlanningScreen;
use crate::projects::ProjectsScreen;
use crate::settings::SettingsScreen;
use crate::shell::Connection;
use crate::usage::UsagePanel;
use crate::widgets;
use autopilot_chat::WidgetRegistry;
use autopilot_shared::api::{ApiClient, Harness, Project, Provider, Runtime, Workstream};
use autopilot_shared::attention;
use autopilot_shared::present::{self, CloseGuard, OpenProjects, ProjectScope};
use autopilot_shared::stream::LiveStream;
use autopilot_shared::surface::{Route, Screen, ViewState, TEST_INPUT_ENV};
use autopilot_shared::task_refs::TaskDirectory;
use autopilot_ui::harness;
use autopilot_ui::list::{SelectNext, SelectPrevious};
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, theme, UI_FONT};
use data::Inbound;
use detail::Detail;
use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;
use gpui::{
    actions, div, prelude::*, px, Context, Entity, FocusHandle, Subscription,
    UniformListScrollHandle, Window,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use switcher::{ProjectSwitcher, SwitcherEvent};

actions!(
    engineering,
    [
        ShowActivity,
        ShowChanges,
        FocusList,
        ShowEngineering,
        ShowPlanning,
        ShowProjects,
        ShowDesign,
        ImportProjects
    ]
);

pub struct Options {
    pub api: String,
    pub token: Option<String>,
    pub workstream: Option<String>,
    /// Read `--control` lines on stdin.
    pub control: bool,
    pub capture: Option<(PathBuf, Duration, bool)>,
    /// Development harness: start with the usage inspector open.
    pub open_usage: bool,
    pub show_changes: Option<bool>,
    pub state: Option<PathBuf>,
    pub screen: Option<Screen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Activity,
    Changes,
    Memory,
}

/// A tab close held back by running or unknown work until the user confirms.
struct PendingClose {
    project_id: String,
    project_name: String,
    guard: CloseGuard,
}

pub struct EngineeringView {
    client: ApiClient,
    links: LinkHandler,
    /// What task references in every chat resolve against.
    tasks: Rc<RefCell<TaskDirectory>>,
    task_read: crate::screen::Coalesced,
    test_input: bool,
    state_path: Option<PathBuf>,
    workstreams: Vec<Workstream>,
    projects: HashMap<String, Project>,
    /// Projects in the web's tab order.
    project_order: Vec<Project>,
    /// The projects whose tabs are open, in the user's explicit order.
    open: OpenProjects,
    /// A tab close waiting on the running-work guard.
    pending_close: Option<PendingClose>,
    runtimes: Vec<Runtime>,
    /// Mirrors `catalog`, the one app-wide reading of harnesses and runtimes.
    harnesses: Vec<Harness>,
    catalog: Entity<autopilot_ui::HarnessCatalog>,
    /// The archive, loaded the first time its group opens.
    archived: Option<Vec<Workstream>>,
    archived_loading: bool,
    scope: ProjectScope,
    /// Sidebar sections the user opened or closed (`shell::nav::is_open`).
    groups: BTreeMap<String, bool>,
    /// The sidebar row j/k last moved to (a workstream can have several).
    row_cursor: Option<usize>,
    /// The highest event seq seen, as the web's status bar shows it.
    cursor: i64,
    /// A transient status-bar note, such as a failed archive load.
    note: Option<String>,
    providers: Vec<Provider>,
    registry: Rc<WidgetRegistry>,
    loaded: bool,
    load_error: Option<String>,
    selected: Option<String>,
    pending_selection: Option<String>,
    detail: Option<Detail>,
    tab: Tab,
    connection: Connection,
    focus: FocusHandle,
    diff_scroll: UniformListScrollHandle,
    inbound: UnboundedSender<Inbound>,
    stream: Option<LiveStream>,
    screen: Screen,
    planning: Option<Entity<PlanningScreen>>,
    design: Option<Entity<DesignScreen>>,
    portfolio: Option<Entity<ProjectsScreen>>,
    settings_screen: Option<Entity<SettingsScreen>>,
    /// The Preferences window, while it is open.
    preferences: Option<gpui::WindowHandle<crate::preferences::PreferencesWindow>>,
    /// What the state file said, for screens not opened yet.
    saved: ViewState,
    attention: attention::Tracker,
    overlays: search::Overlays,
    switcher: Entity<ProjectSwitcher>,
    capture: Entity<CaptureCenter>,
    bug_report: Entity<BugReporter>,
    /// Harness health and recorded usage; also renders the shared inspector.
    usage: Entity<UsagePanel>,
    _screens: Vec<Subscription>,
}

impl EngineeringView {
    pub fn new(options: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (inbound, mut receiver) = unbounded::<Inbound>();
        let focus = cx.focus_handle();
        window.focus(&focus);

        cx.spawn_in(window, async move |this, cx| {
            while let Some(message) = receiver.next().await {
                let keep_going = this
                    .update_in(cx, |this, window, cx| {
                        this.handle_inbound(message, window, cx)
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        if options.control {
            let sender = inbound.clone();
            control::listen(move |input| {
                let _ = sender.unbounded_send(Inbound::Control(input));
            });
        }

        // Relative times ("3m ago") need a periodic repaint even when idle.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(30))
                .await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        })
        .detach();

        if let Some((path, delay, exit)) = options.capture {
            harness::capture_after(path, delay, exit, window, cx);
        }

        let saved = options
            .state
            .as_deref()
            .map(ViewState::load)
            .unwrap_or_default();
        let saved_tab = saved.tab.as_deref();
        let tab = if options.show_changes == Some(true) || (options.show_changes.is_none() && saved_tab == Some("changes")) {
            Tab::Changes
        } else if options.show_changes.is_none() && saved_tab == Some("memory") {
            Tab::Memory
        } else {
            Tab::Activity
        };

        let client = ApiClient::new(options.api).with_token(options.token);
        autopilot_ui::images::init(client.clone(), cx);
        let catalog = autopilot_ui::harness_picker::init(client.clone(), cx);
        let catalog_events = cx.observe(&catalog, |this: &mut Self, catalog, cx| {
            let (harnesses, runtimes) = {
                let catalog = catalog.read(cx);
                (catalog.harnesses().to_vec(), catalog.runtimes().to_vec())
            };
            this.harnesses = harnesses;
            this.runtimes = runtimes;
            this.sync_screens(cx);
            cx.notify();
        });
        let capture = {
            let (client, focus) = (client.clone(), focus.clone());
            cx.new(|cx| CaptureCenter::new(client, focus, window, cx))
        };
        let capture_events = cx.subscribe(&capture, Self::on_capture_event);
        let bug_report = {
            let (client, focus) = (client.clone(), focus.clone());
            cx.new(|cx| BugReporter::new(client, focus, window, cx))
        };
        // The open set is new state, so a state file from before it has none.
        // The selected project was a visible tab then, so keep it open rather
        // than dropping the user's current context on upgrade.
        let mut open = OpenProjects::from_ids(saved.open_projects.clone());
        if open.is_empty() {
            if let Some(id) = &saved.project_id {
                open.open(id.clone());
            }
        }
        let switcher = cx.new(|cx| {
            ProjectSwitcher::new(Vec::new(), open.ids().to_vec(), focus.clone(), window, cx)
        });
        let switcher_events = cx.subscribe_in(
            &switcher,
            window,
            |this, _, event: &SwitcherEvent, window, cx| {
                let SwitcherEvent::Open(id) = event;
                this.set_scope(ProjectScope::Project(id.clone()), cx);
                window.focus(&this.focus);
            },
        );
        let usage = {
            let (client, focus) = (client.clone(), focus.clone());
            cx.new(|cx| UsagePanel::new(client, focus, cx))
        };
        let usage_events = cx.subscribe(&usage, Self::on_usage_event);
        let tasks = Rc::new(RefCell::new(TaskDirectory::default()));
        let mut view = Self {
            client,
            links: task_links::link_handler(tasks.clone(), cx.entity().downgrade()),
            tasks,
            task_read: crate::screen::Coalesced::default(),
            test_input: options.control && std::env::var(TEST_INPUT_ENV).as_deref() == Ok("1"),
            state_path: options.state,
            workstreams: Vec::new(),
            projects: HashMap::new(),
            project_order: Vec::new(),
            open,
            pending_close: None,
            runtimes: Vec::new(),
            harnesses: Vec::new(),
            catalog,
            archived: None,
            archived_loading: false,
            scope: saved
                .project_id
                .clone()
                .map(ProjectScope::Project)
                .unwrap_or_default(),
            groups: saved.groups.clone(),
            row_cursor: None,
            cursor: 0,
            note: None,
            providers: Vec::new(),
            registry: widgets::registry(),
            loaded: false,
            load_error: None,
            selected: None,
            pending_selection: options.workstream.or(saved.workstream_id.clone()),
            detail: None,
            tab,
            connection: Connection::Connecting,
            focus,
            diff_scroll: UniformListScrollHandle::new(),
            inbound,
            stream: None,
            screen: Screen::Engineering,
            planning: None,
            design: None,
            portfolio: None,
            settings_screen: None,
            preferences: None,
            saved,
            attention: attention::Tracker::default(),
            overlays: search::Overlays::default(),
            switcher,
            capture,
            bug_report,
            usage,
            _screens: vec![capture_events, switcher_events, usage_events, catalog_events],
        };
        let screen = options
            .screen
            .or(view.saved.screen)
            .unwrap_or(Screen::Engineering);
        if screen != Screen::Engineering {
            view.show_screen(screen, cx);
        }
        view.load_snapshot(cx);
        view.load_tasks(cx);
        view.load_providers(cx);
        view.poll_machines(cx);
        if view.group_open(present::GroupKey::Archived.key()) {
            view.load_archived(cx);
        }
        view
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    /// Bring the window forward on `route`, selecting its workstream.
    pub fn show_route(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(route.screen, cx);
        if let Some(id) = route.workstream_id {
            if self.loaded {
                self.select(id, cx);
            } else {
                self.pending_selection = Some(id);
            }
        }
        window.activate_window();
        cx.activate(true);
        cx.notify();
    }

    /* ---------------------------------------------------------------- */
    /* Actions                                                           */
    /* ---------------------------------------------------------------- */

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn show_activity(&mut self, _: &ShowActivity, _: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(Tab::Activity, cx);
    }

    fn show_changes(&mut self, _: &ShowChanges, _: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(Tab::Changes, cx);
    }

    fn focus_list(&mut self, _: &FocusList, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        cx.notify();
    }

}

impl Render for EngineeringView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Engineering")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::show_activity))
            .on_action(cx.listener(Self::show_changes))
            .on_action(cx.listener(Self::focus_list))
            .on_action(cx.listener(Self::show_engineering))
            .on_action(cx.listener(Self::show_planning))
            .on_action(cx.listener(Self::show_projects))
            .on_action(cx.listener(Self::show_design))
            .on_action(cx.listener(Self::import_projects))
            .on_action(cx.listener(Self::new_task_action))
            .on_action(cx.listener(Self::open_search))
            .on_action(cx.listener(Self::toggle_capture))
            .size_full()
            .flex()
            .flex_col()
            .bg(color(theme().base.bg))
            .text_color(color(theme().base.text))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .child(self.render_top_bar(window, cx))
            .child(
                match (self.screen, &self.planning, &self.design, &self.portfolio) {
                    (Screen::Planning, Some(planning), _, _) => planning.clone().into_any_element(),
                    (Screen::Design, _, Some(design), _) => design.clone().into_any_element(),
                    (Screen::Projects, _, _, Some(screen)) => screen.clone().into_any_element(),
                    (Screen::Settings, _, _, _) => self
                        .settings_screen
                        .as_ref()
                        .map(|screen| screen.clone().into_any_element())
                        .unwrap_or_else(|| div().into_any_element()),
                    _ => div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(self.render_sidebar(cx))
                        .child(self.render_detail(cx))
                        .into_any_element(),
                },
            )
            .child(self.render_status_bar(cx))
            .children(self.render_overlays())
            .child(self.capture.clone())
            .child(self.bug_report.clone())
            .child(self.usage.clone())
            .children(self.render_close_guard(cx))
    }
}
