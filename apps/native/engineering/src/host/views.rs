use super::{missing, AppWindow, ImportProjects, OpenView, ShowView, KEY_CONTEXT};
use crate::capture::ToggleCapture;
use crate::{bug_report, capture, palette, updates};
use autopilot_plugin::{intents, Host, HostRequest, Intent, Plugin, Registry, View, ViewContext};
use autopilot_shared::layout::{LayoutView, WorkspaceConfig};
use autopilot_shared::navigation;
use autopilot_shared::present::ProjectScope;
use autopilot_shared::shell::ShellKind;
use autopilot_shared::terminal_drawer;
use gpui::{App, Context, KeyBinding, Menu, MenuItem, Window};
use serde_json::Value;

pub fn plugins(extra: &[Box<dyn Plugin>]) -> (Registry, Vec<KeyBinding>) {
    let mut registry = Registry::default();
    registry.install(&autopilot_plugin_engineering::EngineeringPlugin);
    registry.install(&autopilot_plugin_design::DesignPlugin);
    registry.install(&autopilot_plugin_canvas::CanvasPlugin);
    registry.install(&autopilot_plugin_planning::PlanningPlugin);
    registry.install(&autopilot_plugin_projects::ProjectsPlugin);
    registry.install(&autopilot_plugin_workflow::WorkflowPlugin);
    registry.install(&autopilot_plugin_requests::RequestsPlugin);
    registry.install(&autopilot_plugin_settings::SettingsPlugin);
    registry.install(&autopilot_plugin_workspace::WorkspacePlugin);
    registry.install(&autopilot_plugin_linear::LinearPlugin);
    registry.install(&autopilot_plugin_github::GithubPlugin);
    registry.install(&autopilot_plugin_formal_verification::FormalVerificationPlugin);
    for plugin in extra {
        registry.install(plugin.as_ref());
    }
    let bindings = registry.take_bindings();
    (registry, bindings)
}

fn rebind_keys(config: &WorkspaceConfig, plugins: &[KeyBinding], cx: &mut App) {
    use super::{FocusList, ShowActivity, ShowChanges};
    use crate::{CloseWindow, OpenPreferences, Quit};

    cx.clear_key_bindings();
    autopilot_ui::init(cx);
    let terminal = autopilot_kit::terminal_panel::CONTEXT;
    let desktop = autopilot_kit::kept_desktop_panel::CONTEXT;
    let list = format!("{KEY_CONTEXT} && !TextInput && !{terminal} && !{desktop}");
    cx.bind_keys(autopilot_ui::list::bindings(&list));
    cx.bind_keys(autopilot_kit::terminal_panel::bindings());
    cx.bind_keys(autopilot_kit::kept_desktop_panel::bindings());
    cx.bind_keys(plugins.iter().cloned());
    cx.bind_keys(super::overlay_bindings());
    cx.bind_keys(super::tree::bindings());
    cx.bind_keys(super::terminal::bindings());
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

fn menus(config: &WorkspaceConfig, shell: ShellKind) -> Vec<Menu> {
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
                .chain([
                    MenuItem::separator(),
                    MenuItem::action("Next Request", super::requests::NextRequest),
                    MenuItem::action("Handled Requests", super::requests::ShowHandled),
                    MenuItem::action(terminal_drawer::TITLE, super::terminal::ToggleTerminal),
                    MenuItem::action(shell.switch_label(), super::tree::SwitchShell),
                ])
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

    pub(super) fn apply_layout(&mut self, cx: &mut Context<Self>) {
        let config = self.config(cx).clone();
        rebind_keys(&config, &self.plugin_bindings, cx);
        let wide = self.is_tree();
        self.switcher.update(cx, |switcher, cx| switcher.set_wide(wide, cx));
        cx.set_menus(menus(&config, self.saved.shell.kind()));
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

    pub(super) fn show_start_view(
        &mut self,
        wanted: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn view_context(&self) -> ViewContext {
        ViewContext::new(
            self.client.clone(),
            self.links.clone(),
            self.workspace.clone(),
            self.host(),
            self.focus.clone(),
            self.registry.clone(),
        )
    }

    pub(super) fn ensure_view(&mut self, entry: &LayoutView, window: &mut Window, cx: &mut Context<Self>) {
        if self.views.contains_key(&entry.id) {
            return;
        }
        let context = self.view_context().with_saved(self.saved.views.get(&entry.id).cloned().unwrap_or(Value::Null));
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
        self.leave_requests();
        self.ensure_view(&entry, window, cx);
        self.ensure_manager(window, cx);
        self.pending_start = None;
        if self.active == entry.id {
            self.remember_view(cx);
            cx.notify();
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
        self.request_page().or_else(|| self.views.get(&self.active).map(|open| open.view.as_ref()))
    }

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

    pub(super) fn tell_active(
        &mut self,
        intent: Intent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.active_view()
            .is_some_and(|view| view.handle(&intent, window, cx))
    }

    pub(super) fn dispatch(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_request_intent(&intent, window, cx) {
            return;
        }
        if let Some(scope) = intent.scope.clone() {
            self.set_scope(scope, cx);
        }
        if intent.name == intents::TERMINAL_OPEN {
            self.open_terminal(intent.terminal_spot(), cx);
            return;
        }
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
                (!self.is_tree() && navigation::is_node_intent(config, &intent.name)).then_some(Err(()))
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
            HostRequest::Intent(intent) => {
                if self.preferences.is_some_and(|preferences| preferences.is_active(cx) == Some(true)) {
                    window.activate_window();
                }
                self.dispatch(intent, window, cx)
            }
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
                self.load_pending(cx);
                self.load_machines(cx);
                self.load_providers(cx);
            }
            HostRequest::Note(note) => self.note = Some(note),
            HostRequest::OpenPalette => self.open_palette(window, cx),
            HostRequest::NewTask => self.open_new_task(window, cx),
            HostRequest::Voice(command) => {
                self.voice.update(cx, |voice, cx| voice.apply(command, cx))
            }
            _ => {}
        }
    }
}
