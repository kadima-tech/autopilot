//! The seam between the native app's host shell and its plugins.
//!
//! A [`Plugin`] registers contributions (views, tabs, chat widget sets and
//! commands) under `<plugin id>/<contribution id>`. The control plane's
//! layout (`autopilot_shared::layout`) names which contribution fills each
//! view and slot, so the host only ever looks one up by that reference; it
//! knows no view by type. A view reads the app's data from the shared
//! [`Workspace`], and asks the host for anything outside itself through a
//! [`Host`] handle: navigation is an [`Intent`] the layout routes to
//! whichever view handles it.
//!
//! # Staying compatible
//!
//! This crate is the contract a plugin is compiled against, so it only ever
//! grows:
//!
//! - A new kind of contribution is a new method on [`Registrar`]. A plugin
//!   that does not call it is unaffected.
//! - A new hook on [`View`] has a default, so existing views still compile.
//! - What the host hands a plugin ([`ViewContext`], [`Workspace`]) and what a
//!   plugin sends back ([`HostRequest`]) are `#[non_exhaustive]`: a field or
//!   a request can be added without breaking code that reads or matches them.
//! - Intents are names with JSON arguments, not types: a new one needs no
//!   change here, and a view ignores the ones it does not know.
//!
//! [`SDK_VERSION`] counts the changes that could not be made that way. A
//! manifest states the version its client code was written against
//! (`client.sdk`); a plugin written for a later one is shown as needing a
//! newer app rather than built.

use autopilot_chat::WidgetRegistry;
use autopilot_shared::api::{ApiClient, Harness, Project, Provider, Runtime, Workstream};
use autopilot_shared::bug_report::Shown;
use autopilot_shared::layout::{contribution_ref, WorkspaceConfig};
use autopilot_shared::present::ProjectScope;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::usage::ActiveHarness;
use autopilot_ui::markdown::LinkHandler;
use gpui::{AnyView, App, Entity, FocusHandle, KeyBinding, Window};
use serde_json::Value;
use std::collections::HashMap;
use std::rc::Rc;

/// The plugin SDK version this crate implements. It only changes for a
/// breaking change to the contract; see the crate docs for what is not one.
pub const SDK_VERSION: u32 = 1;

/// The intents the built-in views send and handle. A plugin may define more;
/// an intent is only a name the layout maps to a view.
pub mod intents {
    /// Select a workstream: `{ "id" }`.
    pub const WORKSTREAM_OPEN: &str = "workstream.open";
    /// Show a design task: `{ "id" }`.
    pub const DESIGN_TASK_OPEN: &str = "design.task.open";
    /// Show a task on its project's board: `{ "id" }`.
    pub const TASK_OPEN: &str = "task.open";
    /// `task.open` argument: open the ticket's page, not only its card.
    pub const TASK_PAGE: &str = "page";
    /// Show the project's notes, optionally opening one: `{ "id"? }`.
    pub const NOTES_OPEN: &str = "notes.open";
    /// Show the PM, optionally on one conversation: `{ "conversation"? }`.
    pub const PM_OPEN: &str = "pm.open";
    pub const BOARD_OPEN: &str = "board.open";
    /// Show the Head of Product, which supervises every project.
    pub const SUPERVISOR_OPEN: &str = "supervisor.open";
    /// Show a project's page: `{ "id" }`.
    pub const PROJECT_OPEN: &str = "project.open";
    /// Back to the portfolio.
    pub const PROJECT_CLOSE: &str = "project.close";
    /// Show a project's settings, the Settings tab of its Planning view:
    /// `{ "id" }`, scoped to the project.
    pub const PROJECT_SETTINGS_OPEN: &str = "project.settings.open";
    /// The tab contribution that holds a project's settings; the view that
    /// handles [`PROJECT_SETTINGS_OPEN`] shows it.
    pub const PROJECT_SETTINGS_TAB: &str = "autopilot.projects/settings";
    pub const PROJECT_IMPORT: &str = "project.import";
    /// Show a section of Settings: `{ "section" }`, by its layout id.
    pub const SETTINGS_SECTION_OPEN: &str = "settings.section.open";

    /// An argument any navigation intent may carry: the thing in the view to
    /// draw attention to, as a voice target. No view draws it yet.
    pub const HIGHLIGHT: &str = "highlight";

    /// Sent to the view on show rather than routed by the layout.
    /// Create whatever the view creates (⌘N). Unhandled, the host opens New task.
    pub const NEW_ITEM: &str = "new.item";
    pub const SELECT_NEXT: &str = "select.next";
    pub const SELECT_PREVIOUS: &str = "select.previous";
    /// Show one of the view's tabs: `{ "index" }` for the nth, or `{ "tab" }` by its layout id.
    pub const TAB_SHOW: &str = "tab.show";
}

/// Something one view asks another to do, by name. The host shows the view
/// the layout assigns to `name` and hands it the intent.
#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    pub name: String,
    pub args: Value,
    /// The project tab to select first; `None` leaves the scope alone.
    pub scope: Option<ProjectScope>,
}

impl Intent {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            args: Value::Null,
            scope: None,
        }
    }

    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        if !self.args.is_object() {
            self.args = Value::Object(Default::default());
        }
        self.args[key] = value.into();
        self
    }

    pub fn in_project(mut self, project: impl Into<String>) -> Self {
        self.scope = Some(ProjectScope::Project(project.into()));
        self
    }

    pub fn in_all_work(mut self) -> Self {
        self.scope = Some(ProjectScope::All);
        self
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.args.get(key)?.as_str()
    }

    pub fn index(&self, key: &str) -> Option<usize> {
        usize::try_from(self.args.get(key)?.as_u64()?).ok()
    }

    /// The member of `tabs` a `tab.show` intent names: by its layout id
    /// (`tab`), else by its place in the row (`index`).
    pub fn tab<T: Copy>(&self, tabs: &[T], key: impl Fn(T) -> &'static str) -> Option<T> {
        match self.text("tab") {
            Some(id) => tabs.iter().copied().find(|tab| key(*tab) == id),
            None => tabs.get(self.index("index")?).copied(),
        }
    }
}

/// What a view asks of the host.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum HostRequest {
    Intent(Intent),
    /// Select a project tab, or All Work.
    Scope(ProjectScope),
    /// Show the view that handles the intent named `handles`, without
    /// sending it, in the given project when one is named.
    Show {
        handles: String,
        project: Option<String>,
    },
    /// The view's own state changed; save the state file.
    Changed,
    /// A write succeeded; re-read the snapshot and the machines.
    Refresh,
    /// A transient line for the status bar, such as a failed background read.
    Note(String),
    OpenPalette,
    NewTask,
    /// Change voice mode: turn it on or off, or replace its settings.
    Voice(autopilot_shared::voice::settings::Command),
}

/// A view's handle on the host. Requests are queued and run on the host's
/// next turn, so a view may ask from inside its own update.
#[derive(Clone)]
pub struct Host(Rc<dyn Fn(HostRequest)>);

impl Host {
    pub fn new(send: impl Fn(HostRequest) + 'static) -> Self {
        Self(Rc::new(send))
    }

    pub fn request(&self, request: HostRequest) {
        (self.0)(request)
    }

    pub fn intent(&self, intent: Intent) {
        self.request(HostRequest::Intent(intent))
    }

    pub fn changed(&self) {
        self.request(HostRequest::Changed)
    }

    pub fn refresh(&self) {
        self.request(HostRequest::Refresh)
    }
}

/// The app-wide data every view reads. The host keeps it current from the
/// snapshot and the stream; a view observes the entity instead of being
/// handed its own copy.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Workspace {
    /// Projects in tab order.
    pub projects: Vec<Project>,
    /// Unarchived workstreams, most recently updated first.
    pub workstreams: Vec<Workstream>,
    pub runtimes: Vec<Runtime>,
    pub harnesses: Vec<Harness>,
    pub providers: Vec<Provider>,
    pub scope: ProjectScope,
    /// The first snapshot has arrived.
    pub loaded: bool,
    /// The installed plugins and the layout, as the control plane serves them.
    pub config: WorkspaceConfig,
    /// Voice mode: its settings, its state and its models.
    pub voice: autopilot_shared::voice::settings::Snapshot,
}

impl Workspace {
    pub fn new(scope: ProjectScope, config: WorkspaceConfig) -> Self {
        Self {
            scope,
            config,
            ..Default::default()
        }
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    pub fn scope_project(&self) -> Option<&Project> {
        self.project(self.scope.project_id()?)
    }
}

/// What the host gives a view (or a tab) when it creates it.
#[derive(Clone)]
#[non_exhaustive]
pub struct ViewContext {
    pub client: ApiClient,
    pub links: LinkHandler,
    pub workspace: Entity<Workspace>,
    pub host: Host,
    /// The window's own focus, to return to after a click or a closed dialog.
    pub focus: FocusHandle,
    /// What this view's [`View::state`] returned when the window last saved.
    pub saved: Value,
    /// Every contribution this build carries, for the slots a view offers.
    pub registry: Rc<Registry>,
}

impl ViewContext {
    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        workspace: Entity<Workspace>,
        host: Host,
        focus: FocusHandle,
        registry: Rc<Registry>,
    ) -> Self {
        Self {
            client,
            links,
            workspace,
            host,
            focus,
            saved: Value::Null,
            registry,
        }
    }

    pub fn with_saved(mut self, saved: Value) -> Self {
        self.saved = saved;
        self
    }

    /// The saved state as the view's own type, or its default.
    pub fn saved<T: serde::de::DeserializeOwned + Default>(&self) -> T {
        serde_json::from_value(self.saved.clone()).unwrap_or_default()
    }

    /// The slot (`<plugin>/<slot>`) other plugins add chat widgets to.
    pub fn chat_slot(&self, slot: &str) -> ChatSlot {
        ChatSlot {
            registry: self.registry.clone(),
            workspace: self.workspace.clone(),
            slot: slot.to_owned(),
        }
    }
}

/// A chat's widget slot. The view that owns the chat builds its registry
/// through it, so widget sets the layout lists there are included.
#[derive(Clone)]
pub struct ChatSlot {
    registry: Rc<Registry>,
    workspace: Entity<Workspace>,
    slot: String,
}

impl ChatSlot {
    /// The view's own `base` set plus every widget set the layout lists in
    /// the slot. A later set replaces an earlier widget of the same kind, so
    /// a plugin can restyle a built-in. The set is read when the chat is
    /// built; a layout change reaches a chat the next time it is opened.
    pub fn build(&self, mut base: WidgetRegistry, cx: &App) -> Rc<WidgetRegistry> {
        let config = &self.workspace.read(cx).config;
        self.registry.add_widgets(config, &self.slot, &mut base);
        Rc::new(base)
    }
}

/// One view of the app, as the host sees it.
pub trait View {
    fn element(&self) -> AnyView;

    /// Every live message from the control plane, including the ones the host
    /// has already applied to the [`Workspace`].
    fn on_stream(&self, _message: &StreamMessage, _cx: &mut App) {}

    /// What to restore next launch; handed back as [`ViewContext::saved`].
    fn state(&self, _cx: &App) -> Value {
        Value::Null
    }

    /// Carry out an intent. `false` means the view does not handle it.
    fn handle(&self, _intent: &Intent, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }

    /// The harness the view's current run used, for the status bar.
    fn active_harness(&self, _cx: &App) -> Option<ActiveHarness> {
        None
    }

    /// What the view has on show, for a bug report.
    fn shown(&self, _cx: &App) -> Option<Shown> {
        None
    }
}

pub type ViewFactory = Rc<dyn Fn(ViewContext, &mut Window, &mut App) -> Box<dyn View>>;
/// Builds a panel: a view about one thing, placed inside another view's slot.
pub type PanelFactory = Rc<dyn Fn(ViewContext, PanelSubject, &mut Window, &mut App) -> Box<dyn View>>;

/// What a panel is about. The view that owns the slot says; a panel reads the
/// thing itself from the [`Workspace`], so it stays current.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PanelSubject {
    /// The project the panel is shown for, in a project's own slots.
    pub project_id: Option<String>,
}

impl PanelSubject {
    pub fn project(id: impl Into<String>) -> Self {
        Self {
            project_id: Some(id.into()),
        }
    }
}

/// What a command does when chosen: it asks the host through the handle.
pub type Command = Rc<dyn Fn(&Host)>;
/// Adds a plugin's chat widgets to a chat's registry.
pub type WidgetSet = Rc<dyn Fn(&mut WidgetRegistry)>;

/// Every contribution this build has the code for, by reference.
#[derive(Default)]
pub struct Registry {
    views: HashMap<String, ViewFactory>,
    tabs: HashMap<String, ViewFactory>,
    panels: HashMap<String, PanelFactory>,
    commands: HashMap<String, Command>,
    widgets: HashMap<String, WidgetSet>,
    bindings: Vec<KeyBinding>,
}

impl Registry {
    pub fn install(&mut self, plugin: &dyn Plugin) {
        plugin.register(&mut Registrar {
            plugin: plugin.id(),
            registry: self,
        });
    }

    pub fn has_view(&self, reference: &str) -> bool {
        self.views.contains_key(reference)
    }

    /// `None` when this build does not have the contribution's code.
    pub fn create_view(
        &self,
        reference: &str,
        context: ViewContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Box<dyn View>> {
        Some(self.views.get(reference)?(context, window, cx))
    }

    pub fn has_tab(&self, reference: &str) -> bool {
        self.tabs.contains_key(reference)
    }

    /// A tab another plugin contributes into a view's slot.
    pub fn create_tab(
        &self,
        reference: &str,
        context: ViewContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Box<dyn View>> {
        Some(self.tabs.get(reference)?(context, window, cx))
    }

    pub fn has_panel(&self, reference: &str) -> bool {
        self.panels.contains_key(reference)
    }

    /// A panel a plugin contributes into a view's slot, about `subject`.
    pub fn create_panel(
        &self,
        reference: &str,
        context: ViewContext,
        subject: PanelSubject,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Box<dyn View>> {
        Some(self.panels.get(reference)?(context, subject, window, cx))
    }

    pub fn command(&self, reference: &str) -> Option<Command> {
        self.commands.get(reference).cloned()
    }

    /// Add to `registry` every widget set the layout lists in `slot` that
    /// this build has the code for, in the layout's order.
    pub fn add_widgets(&self, config: &WorkspaceConfig, slot: &str, registry: &mut WidgetRegistry) {
        for reference in config.resolved.slot(slot) {
            if let Some(set) = self.widgets.get(reference) {
                set(registry);
            }
        }
    }

    /// The key bindings the plugins declared, to bind once at launch.
    pub fn take_bindings(&mut self) -> Vec<KeyBinding> {
        std::mem::take(&mut self.bindings)
    }
}

/// What a plugin registers through; it scopes every id to the plugin. Each
/// method takes the contribution id the plugin's manifest declares.
pub struct Registrar<'a> {
    plugin: &'static str,
    registry: &'a mut Registry,
}

impl Registrar<'_> {
    fn reference(&self, id: &str) -> String {
        contribution_ref(self.plugin, id)
    }

    /// A top-level view.
    pub fn view(
        &mut self,
        id: &str,
        factory: impl Fn(ViewContext, &mut Window, &mut App) -> Box<dyn View> + 'static,
    ) {
        let reference = self.reference(id);
        self.registry.views.insert(reference, Rc::new(factory));
    }

    /// A tab for another view's slot. The view that owns the slot shows it
    /// where the layout lists it and forwards the stream to it.
    pub fn tab(
        &mut self,
        id: &str,
        factory: impl Fn(ViewContext, &mut Window, &mut App) -> Box<dyn View> + 'static,
    ) {
        let reference = self.reference(id);
        self.registry.tabs.insert(reference, Rc::new(factory));
    }

    /// A panel for another view's slot, such as a tracker's connection in a
    /// project's Integrations tab. It shows while its plugin is on.
    pub fn panel(
        &mut self,
        id: &str,
        factory: impl Fn(ViewContext, PanelSubject, &mut Window, &mut App) -> Box<dyn View> + 'static,
    ) {
        let reference = self.reference(id);
        self.registry.panels.insert(reference, Rc::new(factory));
    }

    /// A command for the palette; its title is the manifest's.
    pub fn command(&mut self, id: &str, run: impl Fn(&Host) + 'static) {
        let reference = self.reference(id);
        self.registry.commands.insert(reference, Rc::new(run));
    }

    /// Chat widgets for a chat's slot, such as `autopilot.engineering/chat`.
    pub fn widgets(&mut self, id: &str, add: impl Fn(&mut WidgetRegistry) + 'static) {
        let reference = self.reference(id);
        self.registry.widgets.insert(reference, Rc::new(add));
    }

    pub fn bindings(&mut self, bindings: impl IntoIterator<Item = KeyBinding>) {
        self.registry.bindings.extend(bindings);
    }
}

/// A unit of contributions with the id its manifest declares.
pub trait Plugin {
    fn id(&self) -> &'static str;
    fn register(&self, registrar: &mut Registrar);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Kanban;

    struct Nothing;

    impl View for Nothing {
        fn element(&self) -> AnyView {
            unreachable!("not rendered in tests")
        }
    }

    impl Plugin for Kanban {
        fn id(&self) -> &'static str {
            "acme.kanban"
        }

        fn register(&self, registrar: &mut Registrar) {
            registrar.view("view", |_, _, _| Box::new(Nothing));
            registrar.tab("cards", |_, _, _| Box::new(Nothing));
            registrar.command("open", |host| host.intent(Intent::new(intents::BOARD_OPEN)));
        }
    }

    #[test]
    fn a_plugins_contributions_are_scoped_to_its_id() {
        let mut registry = Registry::default();
        registry.install(&Kanban);
        assert!(registry.has_view("acme.kanban/view"));
        assert!(!registry.has_view("view"));
        assert!(!registry.has_view("autopilot.planning/view"));
        assert!(registry.has_tab("acme.kanban/cards"));
        assert!(!registry.has_view("acme.kanban/cards"), "a tab is not a view");
    }

    #[test]
    fn a_command_asks_the_host_through_the_handle() {
        let mut registry = Registry::default();
        registry.install(&Kanban);
        let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
        let host = {
            let asked = asked.clone();
            Host::new(move |request| asked.borrow_mut().push(request))
        };
        registry.command("acme.kanban/open").expect("command")(&host);
        assert_eq!(
            *asked.borrow(),
            [HostRequest::Intent(Intent::new(intents::BOARD_OPEN))]
        );
        assert!(registry.command("acme.kanban/missing").is_none());
    }

    #[test]
    fn an_intent_carries_named_arguments_and_a_scope() {
        let intent = Intent::new(intents::WORKSTREAM_OPEN)
            .with("id", "ws_1")
            .with("index", 2)
            .in_project("proj_1");
        assert_eq!(intent.text("id"), Some("ws_1"));
        assert_eq!(intent.index("index"), Some(2));
        assert_eq!(intent.text("missing"), None);
        assert_eq!(intent.scope, Some(ProjectScope::Project("proj_1".into())));
        assert_eq!(Intent::new(intents::BOARD_OPEN).in_all_work().scope, Some(ProjectScope::All));
    }

    #[test]
    fn a_tab_is_named_by_its_layout_id_or_its_place_in_the_row() {
        let tabs = ["conversation", "board", "notes"];
        let show = || Intent::new(intents::TAB_SHOW);
        let named = |intent: Intent| intent.tab(&tabs, |tab| tab);
        assert_eq!(named(show().with("tab", "board")), Some("board"));
        assert_eq!(named(show().with("tab", "calendar")), None, "a tab the view does not have");
        assert_eq!(named(show().with("index", 2)), Some("notes"));
        assert_eq!(named(show().with("index", 9)), None);
        assert_eq!(named(show().with("tab", "notes").with("index", 0)), Some("notes"), "the id wins");
        assert_eq!(named(show()), None);
    }
}
