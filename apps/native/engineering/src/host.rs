//! The app window: the shell around whatever views the layout names.
//!
//! The host owns what every view shares (the API client, the snapshot and
//! live stream, the project tabs, the top and status bars, the overlays and
//! the state file) and knows no view by type. A view is a contribution
//! looked up in the plugin [`Registry`] by the reference the control plane's
//! layout gives; navigation between views is an [`Intent`] the layout routes.

mod capture;
mod chrome;
mod data;
mod missing;
mod navigation;
mod overlays;
mod report;
pub mod switcher;
mod task_links;
mod views;
mod voice;

pub use overlays::{bindings as overlay_bindings, NewTask, OpenSearch};
pub use views::plugins;

use crate::bug_report::BugReporter;
use crate::capture::CaptureCenter;
use crate::control;
use crate::shell::Connection;
use crate::updates::Updater;
use crate::usage::UsagePanel;
use crate::voice::VoiceService;
use autopilot_plugin::{intents, Intent, Registry, View, Workspace};
use autopilot_shared::api::ApiClient;
use autopilot_shared::attention;
use autopilot_shared::navigation::{ProjectWorkflows, RememberedViews};
use autopilot_shared::present::{CloseGuard, OpenProjects, ProjectScope};
use autopilot_shared::stream::LiveStream;
use autopilot_shared::surface::{Route, ViewId, ViewState, TEST_INPUT_ENV};
use autopilot_shared::refs::RefDirectory;
use autopilot_shared::view_state::EngineeringState;
use autopilot_shared::window_capture::CaptureFlags;
use autopilot_ui::harness;
use autopilot_ui::list::{SelectNext, SelectPrevious};
use autopilot_ui::resizable;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, theme, UI_FONT};
use data::Inbound;
use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;
use gpui::{
    actions, div, prelude::*, px, Context, Entity, FocusHandle, KeyBinding, Subscription, Task,
    Window,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use switcher::{ProjectSwitcher, SwitcherEvent};

/// How long a resized panel waits before the state file is written, so a
/// drag writes once rather than on every move.
const PANEL_SAVE_DELAY: Duration = Duration::from_millis(400);

/// The key context of the whole window.
pub const KEY_CONTEXT: &str = "Engineering";

actions!(
    host,
    [ShowActivity, ShowChanges, FocusList, ImportProjects]
);

/// Show a view of the main window by its layout id.
#[derive(Clone, PartialEq, Default, gpui::Action)]
#[action(namespace = host, no_json)]
pub struct ShowView {
    pub view: String,
}

pub struct Options {
    pub api: String,
    pub token: Option<String>,
    pub workstream: Option<String>,
    /// Read `--control` lines on stdin.
    pub control: bool,
    pub capture: CaptureFlags,
    /// Development harness: start with the allowance popover open.
    pub open_usage: bool,
    /// Development harness: start with the voice popover open.
    pub open_voice: bool,
    /// Development harness: open the New task dialog once the projects loaded.
    pub open_new_task: bool,
    /// Development harness: open this ticket's page once the projects loaded.
    pub open_task: Option<String>,
    /// Development harness: start with Settings open on this section;
    /// `--capture` captures that window.
    pub open_settings: Option<String>,
    /// Development harness: start with the update dialog open, checking
    /// (`check`) or on a fixed state.
    pub open_updates: Option<String>,
    /// Development harness: open the bug reporter, from a failed call when
    /// one is given.
    pub open_bug_report: Option<Option<autopilot_shared::bug_report::FailingCall>>,
    pub show_changes: Option<bool>,
    pub state: Option<PathBuf>,
    pub screen: Option<ViewId>,
    /// Development harness: the initial window size, for a minimum-width
    /// screenshot of the shell.
    pub window_size: Option<(f32, f32)>,
}

/// A tab close held back by running or unknown work until the user confirms.
struct PendingClose {
    project_id: String,
    project_name: String,
    guard: CloseGuard,
}

/// A view the window has created, and the contribution it came from.
struct OpenView {
    contribution: String,
    view: Box<dyn View>,
}

pub struct AppWindow {
    client: ApiClient,
    links: LinkHandler,
    /// What task references in every chat resolve against.
    tasks: Rc<RefCell<RefDirectory>>,
    task_read: autopilot_kit::screen::Coalesced,
    test_input: bool,
    state_path: Option<PathBuf>,
    /// The app's data, which every view observes.
    workspace: Entity<Workspace>,
    registry: Rc<Registry>,
    /// The plugins' own key bindings, rebound with the layout's shortcuts.
    plugin_bindings: Vec<KeyBinding>,
    /// The views created so far, by layout id.
    views: HashMap<String, OpenView>,
    /// The main-window view on show.
    active: String,
    /// The view the window was asked to start on, until the control plane's
    /// layout has been applied once or the user goes somewhere themselves.
    /// The first layout comes from the state file or the built-in defaults,
    /// which may not have that view, or may have another default.
    pending_start: Option<Option<String>>,
    /// The projects whose tabs are open, in the user's explicit order.
    open: OpenProjects,
    /// Each project's workflow as last read: its tab's sub-views.
    workflows: ProjectWorkflows,
    /// The sub-view each project tab showed last.
    project_views: RememberedViews,
    /// A tab close waiting on the running-work guard.
    pending_close: Option<PendingClose>,
    catalog: Entity<autopilot_ui::HarnessCatalog>,
    /// The highest event seq seen, as the web's status bar shows it.
    cursor: i64,
    /// A transient status-bar note, such as a failed archive load.
    note: Option<String>,
    connection: Connection,
    focus: FocusHandle,
    inbound: UnboundedSender<Inbound>,
    stream: Option<LiveStream>,
    /// The Preferences window, while it is open.
    preferences: Option<gpui::WindowHandle<crate::preferences::PreferencesWindow>>,
    /// Development harness: a screenshot to take of the Preferences window,
    /// at `--window-size` when one is given.
    preferences_capture: Option<(CaptureFlags, Option<(f32, f32)>)>,
    /// What the state file said, for views not opened yet.
    saved: ViewState,
    attention: attention::Tracker,
    overlays: overlays::Overlays,
    switcher: Entity<ProjectSwitcher>,
    capture: Entity<CaptureCenter>,
    bug_report: Entity<BugReporter>,
    /// The app's own updates: the hourly check and the dialog.
    updates: Entity<Updater>,
    /// Harness health and recorded usage; also renders the shared inspector.
    usage: Entity<UsagePanel>,
    /// Voice mode: the microphone, the wake phrase and the voice agent.
    voice: Entity<VoiceService>,
    /// The state file write after a panel was resized, once the drag settles.
    panel_save: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl AppWindow {
    pub fn new(
        options: Options,
        registry: Rc<Registry>,
        plugin_bindings: Vec<KeyBinding>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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

        let mut preferences_capture = None;
        match options.capture.request() {
            Some(_) if options.open_settings.is_some() => {
                preferences_capture = Some((options.capture.clone(), options.window_size))
            }
            Some(request) => harness::capture_after(request, window, cx),
            None => {}
        }

        let mut saved = options
            .state
            .as_deref()
            .map(ViewState::load)
            .unwrap_or_default();
        // `--tab` and `--workstream` override what the Engineering view saved.
        if options.show_changes.is_some() || options.workstream.is_some() {
            let mut engineering: EngineeringState = saved.view(ViewId::ENGINEERING);
            if let Some(changes) = options.show_changes {
                engineering.tab = Some(if changes { "changes" } else { "activity" }.to_owned());
            }
            if options.workstream.is_some() {
                engineering.workstream_id = options.workstream.clone();
            }
            saved.views.insert(
                ViewId::ENGINEERING.to_owned(),
                serde_json::to_value(engineering).unwrap_or_default(),
            );
        }

        if let Some(dir) = autopilot_shared::local_plugins::support_dir() {
            autopilot_shared::read_cache::set_dir(dir);
        }
        let token = options.token.clone();
        let client = ApiClient::new(options.api).with_token(options.token);
        autopilot_ui::images::init(client.clone(), cx);
        let catalog = autopilot_ui::harness_picker::init(client.clone(), cx);
        let catalog_events = cx.observe(&catalog, |this: &mut Self, catalog, cx| {
            let (harnesses, runtimes) = {
                let catalog = catalog.read(cx);
                (catalog.harnesses().to_vec(), catalog.runtimes().to_vec())
            };
            this.workspace.update(cx, |app, cx| {
                app.harnesses = harnesses;
                app.runtimes = runtimes;
                cx.notify();
            });
            this.sync_shell(cx);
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
        let updates = {
            let (client, focus) = (client.clone(), focus.clone());
            // A capture run never stops to offer an update.
            let automatic = options.capture.request().is_none();
            cx.new(|cx| Updater::new(client, token, focus, automatic, cx))
        };
        let updates_redraw = cx.observe(&updates, |_, _, cx| cx.notify());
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
                this.select_scope(ProjectScope::Project(id.clone()), window, cx);
                window.focus(&this.focus);
            },
        );
        let usage = cx.new(|_| UsagePanel::new());
        let usage_events = cx.subscribe(&usage, Self::on_usage_event);
        // The popover is rendered inside the status bar, so the window has to
        // repaint when the panel's own state changes (open, refresh, close).
        let usage_redraw = cx.observe(&usage, |_, _, cx| cx.notify());
        let voice = {
            let (client, settings) = (client.clone(), saved.voice.clone());
            cx.new(|cx| VoiceService::new(client, settings, cx))
        };
        let voice_events = cx.subscribe_in(&voice, window, Self::on_voice_event);
        let voice_redraw = cx.observe(&voice, |_, _, cx| cx.notify());
        let tasks = Rc::new(RefCell::new(RefDirectory::default()));

        // The layout last served stands in until the control plane answers,
        // so the window opens on the user's own setup.
        let config = saved.workspace.clone().unwrap_or_default().usable();
        let scope = saved
            .project_id
            .clone()
            .map(ProjectScope::Project)
            .unwrap_or_default();
        let workspace = cx.new(|_| Workspace::new(scope, config));
        // Panel widths are kept per project: they follow the project tab.
        resizable::init(saved.panel_sizes.clone(), saved.project_id.clone(), cx);
        let panel_scope = cx.observe(&workspace, |_, workspace, cx| {
            let project = workspace.read(cx).scope.project_id().map(str::to_owned);
            resizable::set_project(project.as_deref(), cx);
        });
        let panel_saves = cx.observe_global::<resizable::PanelLayout>(|this: &mut Self, cx| {
            this.panel_save = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PANEL_SAVE_DELAY).await;
                let _ = this.update(cx, |this, cx| this.save_state(cx));
            }));
        });
        let wanted = options.screen.clone().or(saved.screen.clone());
        let mut view = Self {
            links: task_links::link_handler(tasks.clone(), inbound.clone()),
            client,
            tasks,
            task_read: autopilot_kit::screen::Coalesced::default(),
            test_input: options.control && std::env::var(TEST_INPUT_ENV).as_deref() == Ok("1"),
            state_path: options.state,
            workspace,
            registry,
            plugin_bindings,
            views: HashMap::new(),
            active: String::new(),
            pending_start: None,
            project_views: saved.project_views.clone(),
            open,
            workflows: ProjectWorkflows::default(),
            pending_close: None,
            catalog,
            cursor: 0,
            note: None,
            connection: Connection::Connecting,
            focus,
            inbound,
            stream: None,
            preferences: None,
            preferences_capture,
            saved,
            attention: attention::Tracker::default(),
            overlays: overlays::Overlays::default(),
            switcher,
            capture,
            bug_report,
            updates,
            usage,
            voice,
            panel_save: None,
            _subscriptions: vec![
                panel_scope,
                panel_saves,
                updates_redraw,
                voice_events,
                voice_redraw,
                capture_events,
                switcher_events,
                usage_events,
                usage_redraw,
                catalog_events,
            ],
        };
        view.sync_voice(cx);
        view.apply_layout(cx);
        let wanted = wanted.map(|id| id.as_str().to_owned());
        view.show_start_view(wanted.as_deref(), window, cx);
        view.pending_start = Some(wanted);
        view.load_snapshot(cx);
        for project in view.open.ids().to_vec() {
            view.load_workflow(&project, cx);
        }
        view.load_workspace(cx);
        view.load_tasks(cx);
        view.load_providers(cx);
        view.poll_machines(cx);
        view
    }

    /// The view on show, by layout id.
    pub fn screen(&self) -> ViewId {
        ViewId::new(&self.active)
    }

    /// Bring the window forward on `route`, selecting its workstream.
    pub fn show_route(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        match route.workstream_id {
            Some(id) => self.dispatch(
                Intent::new(intents::WORKSTREAM_OPEN).with("id", id),
                window,
                cx,
            ),
            None => self.show_view(route.view.as_str(), window, cx),
        }
        window.activate_window();
        cx.activate(true);
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_active(Intent::new(intents::SELECT_NEXT), window, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_active(Intent::new(intents::SELECT_PREVIOUS), window, cx);
    }

    fn show_activity(&mut self, _: &ShowActivity, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_active(Intent::new(intents::TAB_SHOW).with("index", 0), window, cx);
    }

    fn show_changes(&mut self, _: &ShowChanges, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_active(Intent::new(intents::TAB_SHOW).with("index", 1), window, cx);
    }

    fn focus_list(&mut self, _: &FocusList, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        cx.notify();
    }

    fn on_show_view(&mut self, action: &ShowView, window: &mut Window, cx: &mut Context<Self>) {
        self.show_view(&action.view, window, cx);
    }

    /// "Check for Updates…" from the Autopilot menu.
    pub fn check_for_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        self.updates.update(cx, |updates, cx| updates.check_now(window, cx));
    }

    /// Development harness: `--open-updates STATE`.
    pub fn preview_updates(&mut self, state: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.updates.update(cx, |updates, cx| updates.open_preview(state, window, cx));
    }

    /// The Projects view's "Import from Conductor" dialog, from any view.
    fn import_projects(&mut self, _: &ImportProjects, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Intent::new(intents::PROJECT_IMPORT), window, cx);
    }
}

impl Render for AppWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::show_activity))
            .on_action(cx.listener(Self::show_changes))
            .on_action(cx.listener(Self::focus_list))
            .on_action(cx.listener(Self::on_show_view))
            .on_action(cx.listener(Self::import_projects))
            .on_action(cx.listener(Self::new_task_action))
            .on_action(cx.listener(Self::open_search))
            .on_action(cx.listener(Self::toggle_capture))
            .size_full()
            .flex()
            .flex_col()
            .bg(color(theme().base.panel))
            .text_color(color(theme().base.text))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .child(self.render_top_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_rail(cx))
                    .child(crate::shell::content_frame(
                        self.active_view().map(|view| view.element().into_any_element()),
                    )),
            )
            .child(self.render_status_bar(window, cx))
            .children(self.render_overlays())
            .child(self.capture.clone())
            .child(self.bug_report.clone())
            .child(self.updates.clone())
            .children(self.render_close_guard(cx))
    }
}
