//! Which views the window shows: the plugins this build carries, the views
//! the layout names, and the intents routed between them.

use super::{missing, AppWindow, ImportProjects, OpenView, ShowView, KEY_CONTEXT};
use crate::capture::ToggleCapture;
use crate::{bug_report, capture, palette, updates};
use autopilot_plugin::{Host, HostRequest, Intent, Plugin, Registry, View, ViewContext};
use autopilot_shared::layout::{LayoutView, WorkspaceConfig};
use autopilot_shared::navigation;
use autopilot_shared::present::ProjectScope;
use gpui::{App, Context, KeyBinding, Menu, MenuItem, Window};
use serde_json::Value;

/// Every plugin compiled into this build (the built-in ones and `extra`, the
/// installed ones this computer's build added), and the key bindings they declare.
pub fn plugins(extra: &[Box<dyn Plugin>]) -> (Registry, Vec<KeyBinding>) {
    let mut registry = Registry::default();
    registry.install(&autopilot_plugin_engineering::EngineeringPlugin);
    registry.install(&autopilot_plugin_design::DesignPlugin);
    registry.install(&autopilot_plugin_canvas::CanvasPlugin);
    registry.install(&autopilot_plugin_planning::PlanningPlugin);
    registry.install(&autopilot_plugin_projects::ProjectsPlugin);
    registry.install(&autopilot_plugin_workflow::WorkflowPlugin);
    registry.install(&autopilot_plugin_settings::SettingsPlugin);
    registry.install(&autopilot_plugin_workspace::WorkspacePlugin);
    registry.install(&autopilot_plugin_linear::LinearPlugin);
    registry.install(&autopilot_plugin_github::GithubPlugin);
    for plugin in extra {
        registry.install(plugin.as_ref());
    }
    let bindings = registry.take_bindings();
    (registry, bindings)
}

/// Bind every key afresh: the app's own, the plugins' and the layout's view
/// shortcuts. A layout change calls this again, so a shortcut the layout no
/// longer assigns stops working.
fn rebind_keys(config: &WorkspaceConfig, plugins: &[KeyBinding], cx: &mut App) {
    use super::{FocusList, ShowActivity, ShowChanges};
    use crate::{CloseWindow, OpenPreferences, Quit};

    cx.clear_key_bindings();
    autopilot_ui::init(cx);
    // Plain keys navigate only while neither the composer nor a terminal is
    // focused: a shell types them.
    let terminal = autopilot_kit::terminal_panel::CONTEXT;
    let desktop = autopilot_kit::kept_desktop_panel::CONTEXT;
    let list = format!("{KEY_CONTEXT} && !TextInput && !{terminal} && !{desktop}");
    cx.bind_keys(autopilot_ui::list::bindings(&list));
    cx.bind_keys(autopilot_kit::terminal_panel::bindings());
    cx.bind_keys(autopilot_kit::kept_desktop_panel::bindings());
    cx.bind_keys(plugins.iter().cloned());
    cx.bind_keys(super::overlay_bindings());
    cx.bind_keys(palette::bindings());
    cx.bind_keys(super::switcher::bindings());
    cx.bind_keys(capture::bindings());
    cx.bind_keys(bug_report::bindings());
    cx.bind_keys(updates::bindings());
    cx.bind_keys([
        KeyBinding::new("1", ShowActivity, Some(&list)),
        KeyBinding::new("2", ShowChanges, Some(&list)),
        KeyBinding::new("escape", FocusList, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-i", ImportProjects, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-,", OpenPreferences, None),
    ]);
    cx.bind_keys(config.resolved.main_views().filter_map(|view| {
        let shortcut = view.shortcut.as_deref()?;
        let action = ShowView {
            view: view.id.clone(),
        };
        Some(KeyBinding::new(shortcut, action, Some(KEY_CONTEXT)))
    }));
}

/// The app menus; the View menu lists the layout's main-window views.
fn menus(config: &WorkspaceConfig) -> Vec<Menu> {
    use crate::{CloseWindow, OpenPreferences, Quit};

    vec![
        Menu {
            name: "Autopilot".into(),
            items: vec![
                MenuItem::action(autopilot_shared::app_update::MENU_ITEM, updates::CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenPreferences),
                MenuItem::separator(),
                MenuItem::action("Quit Autopilot", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Task", super::NewTask),
                MenuItem::action("Search…", super::OpenSearch),
                MenuItem::separator(),
                MenuItem::action("Capture a Note…", ToggleCapture),
                MenuItem::action("Import Projects…", ImportProjects),
                MenuItem::separator(),
                MenuItem::action("Preferences…", OpenPreferences),
            ],
        },
        Menu {
            name: "View".into(),
            items: config
                .resolved
                .main_views()
                .map(|view| {
                    MenuItem::action(
                        config.view_title(view),
                        ShowView {
                            view: view.id.clone(),
                        },
                    )
                })
                .collect(),
        },
        Menu {
            name: "Window".into(),
            items: vec![MenuItem::action("Close Window", CloseWindow)],
        },
    ]
}

impl AppWindow {
    fn config<'a>(&self, cx: &'a App) -> &'a WorkspaceConfig {
        &self.app(cx).config
    }

    /// The layout changed (or is first applied): menus and shortcuts follow
    /// it, and a view whose contribution it replaced or removed is dropped
    /// so the next show creates the new one.
    pub(super) fn apply_layout(&mut self, cx: &mut Context<Self>) {
        let config = self.config(cx).clone();
        rebind_keys(&config, &self.plugin_bindings, cx);
        cx.set_menus(menus(&config));
        let stale: Vec<String> = self
            .views
            .iter()
            .filter(|(id, open)| {
                self.nav_entry(id, cx)
                    .is_none_or(|view| view.contribution != open.contribution)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            if let Some(open) = self.views.remove(&id) {
                self.saved.views.insert(id, open.view.state(cx));
            }
        }
    }

    /// A newly served configuration. Nothing happens when it is the one on
    /// show, which is every reconnect.
    pub(super) fn set_config(
        &mut self,
        config: WorkspaceConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if &config == self.config(cx) {
            return;
        }
        self.workspace.update(cx, |app, cx| {
            app.config = config;
            cx.notify();
        });
        self.apply_layout(cx);
        if let Some(wanted) = self.pending_start.take() {
            self.show_start_view(wanted.as_deref(), window, cx);
        } else if self.active_view().is_none() {
            let wanted = self.active.clone();
            self.show_start_view(Some(&wanted), window, cx);
        }
        self.save_state(cx);
    }

    /// Show the view the window starts on: `wanted` when the layout has it.
    pub(super) fn show_start_view(
        &mut self,
        wanted: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A project tab opens on `wanted` when it is one of the project's
        // sub-views, else where that project was left (Planning at first).
        if self.app(cx).scope.project_id().is_some() {
            let listed = wanted.and_then(|id| {
                autopilot_shared::navigation::find(&self.nav_views(cx), id).map(|view| view.id().to_owned())
            });
            match listed {
                Some(id) => {
                    self.active.clear();
                    self.show_view(&id, window, cx);
                }
                None => {
                    self.active.clear();
                    self.show_scope_start(window, cx);
                }
            }
            return;
        }
        // All Projects is the portfolio alone: it opens there unless `wanted`
        // names a view outside every project (a project's sub-view, such as
        // the old All Work, needs a project).
        let config = self.config(cx);
        let wanted = wanted.filter(|id| {
            autopilot_shared::navigation::find(&self.nav_views(cx), id).is_some()
                || autopilot_shared::navigation::find(
                    &autopilot_shared::navigation::project_views(
                        autopilot_shared::projects::workflow::default_project_workflow(),
                        config,
                    ),
                    id,
                )
                .is_none()
        });
        let Some(wanted) = wanted else {
            self.active.clear();
            self.show_scope_start(window, cx);
            return;
        };
        let start = config.resolved.start_view(Some(wanted)).map(|view| view.id.clone());
        if let Some(id) = start {
            self.active.clear();
            self.show_view(&id, window, cx);
        }
    }

    pub(super) fn host(&self) -> Host {
        let sender = self.inbound.clone();
        Host::new(move |request| {
            let _ = sender.unbounded_send(super::data::Inbound::Host(request));
        })
    }

    /// The view for a layout entry, created on first use. A contribution
    /// this build has no code for gets a notice in its place.
    fn ensure_view(&mut self, entry: &LayoutView, window: &mut Window, cx: &mut Context<Self>) {
        if self.views.contains_key(&entry.id) {
            return;
        }
        let context = ViewContext::new(
            self.client.clone(),
            self.links.clone(),
            self.workspace.clone(),
            self.host(),
            self.focus.clone(),
            self.registry.clone(),
        )
        .with_saved(self.saved.views.get(&entry.id).cloned().unwrap_or(Value::Null));
        let view = self
            .registry
            .create_view(&entry.contribution, context, window, cx)
            .unwrap_or_else(|| {
                let config = self.config(cx);
                missing::view(
                    &config.view_title(entry),
                    &config.plugin_name(&entry.contribution),
                    cx,
                )
            });
        self.views.insert(
            entry.id.clone(),
            OpenView {
                contribution: entry.contribution.clone(),
                view,
            },
        );
    }

    /// Show a view by its layout id. A view the layout places in Preferences
    /// opens that window instead and leaves the main window where it is.
    pub(super) fn show_view(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.nav_entry(id, cx) else {
            return;
        };
        if self
            .config(cx)
            .resolved
            .preferences_view()
            .is_some_and(|view| view.id == entry.id)
        {
            self.open_preferences(window, cx);
            return;
        }
        self.ensure_view(&entry, window, cx);
        self.pending_start = None;
        if self.active == entry.id {
            self.remember_view(cx);
            return;
        }
        self.active = entry.id;
        self.remember_view(cx);
        self.note = None;
        self.sync_shell(cx);
        self.save_state(cx);
        cx.notify();
    }

    pub(super) fn active_view(&self) -> Option<&dyn View> {
        self.views.get(&self.active).map(|open| open.view.as_ref())
    }

    /// Open the Preferences window (or bring it forward) on the view the
    /// layout places there.
    pub fn open_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.config(cx).resolved.preferences_view().cloned() else {
            return;
        };
        self.ensure_view(&entry, window, cx);
        let Some(open) = self.views.get(&entry.id) else {
            return;
        };
        let element = open.view.element();
        let (capture, size) = self.preferences_capture.take().map_or((None, None), |(flags, size)| (Some(flags), size));
        self.preferences = crate::preferences::open(self.preferences.take(), element, capture, size, cx);
    }

    /// Hand an intent to the view on show. `false` when it does not handle it.
    pub(super) fn tell_active(
        &mut self,
        intent: Intent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.active_view()
            .is_some_and(|view| view.handle(&intent, window, cx))
    }

    /// Route an intent: select its project, show the view the layout assigns
    /// to it, and hand it over.
    pub(super) fn dispatch(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = intent.scope.clone() {
            self.set_scope(scope, cx);
        }
        // A saved workflow names its own nodes. An intent one of them handles
        // opens that node; an intent a node could handle, but this project
        // left out, opens nothing. An empty workflow still uses the layout.
        let routed = {
            let config = self.config(cx);
            let project = self.app(cx).scope.project_id().map(str::to_owned);
            project.as_deref().and_then(|project| {
                let workflow = self.workflows.get(project);
                if workflow.nodes.is_empty() {
                    return None;
                }
                if let Some(id) = navigation::intent_target(workflow, config, &intent.name) {
                    return Some(Ok(id));
                }
                navigation::is_node_intent(config, &intent.name).then_some(Err(()))
            })
        };
        if let Some(routed) = routed {
            if let Ok(id) = routed {
                self.show_view(&id, window, cx);
                if let Some(open) = self.views.get(&id) {
                    open.view.handle(&intent, window, cx);
                }
            }
            self.save_state(cx);
            cx.notify();
            return;
        }
        let target = self.config(cx).resolved.intent_view(&intent.name).map(|view| view.id.clone());
        if let Some(id) = target {
            self.show_view(&id, window, cx);
            if let Some(open) = self.views.get(&id) {
                open.view.handle(&intent, window, cx);
            }
        }
        self.save_state(cx);
        cx.notify();
    }

    /// Show the view that handles `intent`, without sending it.
    pub(super) fn show_handler(&mut self, intent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .config(cx)
            .resolved
            .intent_view(intent)
            .map(|view| view.id.clone());
        if let Some(id) = target {
            self.show_view(&id, window, cx);
        }
    }

    pub(super) fn on_request(
        &mut self,
        request: HostRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request {
            HostRequest::Intent(intent) => self.dispatch(intent, window, cx),
            HostRequest::Scope(scope) => self.set_scope(scope, cx),
            HostRequest::Show { handles, project } => {
                if let Some(id) = project {
                    self.set_scope(ProjectScope::Project(id), cx);
                }
                self.show_handler(&handles, window, cx);
            }
            HostRequest::Changed => self.save_state(cx),
            HostRequest::Refresh => {
                self.load_snapshot(cx);
                self.load_machines(cx);
                self.load_providers(cx);
            }
            HostRequest::Note(note) => self.note = Some(note),
            HostRequest::OpenPalette => self.open_palette(window, cx),
            HostRequest::NewTask => self.open_new_task(window, cx),
            HostRequest::Voice(command) => {
                self.voice.update(cx, |voice, cx| voice.apply(command, cx))
            }
            // A request a later SDK added, from a plugin built against it.
            _ => {}
        }
    }
}
