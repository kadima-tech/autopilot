//! The contract plugins compile against: it only grows, and a change that cannot be additive bumps [`SDK_VERSION`].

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

pub const SDK_VERSION: u32 = 1;

pub mod intents {
    /// `{ "id", "tab"?, "focus"? }`: on the tab by its layout id (Activity when absent), with the
    /// Activity entry keyed `focus` scrolled to and highlighted.
    pub const WORKSTREAM_OPEN: &str = "workstream.open";
    /// The layout id of a workstream's Run tab, where its log is.
    pub const WORKSTREAM_RUN_TAB: &str = "task";
    /// `{ "id" }`.
    pub const DESIGN_TASK_OPEN: &str = "design.task.open";
    /// `{ "id" }`.
    pub const TASK_OPEN: &str = "task.open";
    /// `task.open` argument: open the ticket's page, not only its card.
    pub const TASK_PAGE: &str = "page";
    /// `{ "id"? }`.
    pub const NOTES_OPEN: &str = "notes.open";
    /// `{ "conversation"? }`.
    pub const PM_OPEN: &str = "pm.open";
    pub const BOARD_OPEN: &str = "board.open";
    pub const SUPERVISOR_OPEN: &str = "supervisor.open";
    /// `{ "id" }`.
    pub const PROJECT_OPEN: &str = "project.open";
    pub const PROJECT_CLOSE: &str = "project.close";
    /// The Settings tab of the project's Planning view: `{ "id" }`.
    pub const PROJECT_SETTINGS_OPEN: &str = "project.settings.open";
    pub const PROJECT_SETTINGS_TAB: &str = "autopilot.projects/settings";
    pub const PROJECT_IMPORT: &str = "project.import";
    /// `{ "section" }`, by its layout id.
    pub const SETTINGS_SECTION_OPEN: &str = "settings.section.open";

    /// A voice target to draw attention to; no view draws it yet.
    pub const HIGHLIGHT: &str = "highlight";

    /// Sent to the view on show rather than routed; unhandled, the host opens New task.
    pub const NEW_ITEM: &str = "new.item";
    pub const SELECT_NEXT: &str = "select.next";
    pub const SELECT_PREVIOUS: &str = "select.previous";
    /// `{ "index" }` for the nth, or `{ "tab" }` by its layout id.
    pub const TAB_SHOW: &str = "tab.show";
}

#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    pub name: String,
    pub args: Value,
    /// `None` leaves the scope alone.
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

    pub fn tab<T: Copy>(&self, tabs: &[T], key: impl Fn(T) -> &'static str) -> Option<T> {
        match self.text("tab") {
            Some(id) => tabs.iter().copied().find(|tab| key(*tab) == id),
            None => tabs.get(self.index("index")?).copied(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum HostRequest {
    Intent(Intent),
    Scope(ProjectScope),
    Show {
        handles: String,
        project: Option<String>,
    },
    Changed,
    Refresh,
    Note(String),
    OpenPalette,
    NewTask,
    Voice(autopilot_shared::voice::settings::Command),
}

/// Requests are queued and run on the host's next turn, so a view may ask from inside its own update.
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
    pub loaded: bool,
    pub config: WorkspaceConfig,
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

/// What a contributed tab is about: the project, and the workstream when its host has one selected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Subject {
    pub project_id: Option<String>,
    pub workstream_id: Option<String>,
}

impl Subject {
    pub fn project(id: impl Into<String>) -> Self {
        Self {
            project_id: Some(id.into()),
            workstream_id: None,
        }
    }

    pub fn workstream(project_id: impl Into<String>, workstream_id: impl Into<String>) -> Self {
        Self {
            project_id: Some(project_id.into()),
            workstream_id: Some(workstream_id.into()),
        }
    }
}

#[derive(Clone)]
#[non_exhaustive]
pub struct ViewContext {
    pub client: ApiClient,
    pub links: LinkHandler,
    pub workspace: Entity<Workspace>,
    pub host: Host,
    pub focus: FocusHandle,
    pub saved: Value,
    pub registry: Rc<Registry>,
    pub subject: Subject,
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
            subject: Subject::default(),
        }
    }

    pub fn with_subject(mut self, subject: Subject) -> Self {
        self.subject = subject;
        self
    }

    pub fn with_saved(mut self, saved: Value) -> Self {
        self.saved = saved;
        self
    }

    pub fn saved<T: serde::de::DeserializeOwned + Default>(&self) -> T {
        serde_json::from_value(self.saved.clone()).unwrap_or_default()
    }

    pub fn chat_slot(&self, slot: &str) -> ChatSlot {
        ChatSlot {
            registry: self.registry.clone(),
            workspace: self.workspace.clone(),
            slot: slot.to_owned(),
        }
    }
}

#[derive(Clone)]
pub struct ChatSlot {
    registry: Rc<Registry>,
    workspace: Entity<Workspace>,
    slot: String,
}

impl ChatSlot {
    /// A later set replaces an earlier widget of the same kind; a layout change reaches a chat the next time it is built.
    pub fn build(&self, mut base: WidgetRegistry, cx: &App) -> Rc<WidgetRegistry> {
        let config = &self.workspace.read(cx).config;
        self.registry.add_widgets(config, &self.slot, &mut base);
        Rc::new(base)
    }
}

pub trait View {
    fn element(&self) -> AnyView;

    /// Includes the messages the host has already applied to the [`Workspace`].
    fn on_stream(&self, _message: &StreamMessage, _cx: &mut App) {}

    /// Handed back next launch as [`ViewContext::saved`].
    fn state(&self, _cx: &App) -> Value {
        Value::Null
    }

    /// A tab contributed into another view is told when that view moves to another project or workstream.
    fn subject_changed(&self, _subject: &Subject, _cx: &mut App) {}

    /// `false` means the view does not handle it.
    fn handle(&self, _intent: &Intent, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }

    fn active_harness(&self, _cx: &App) -> Option<ActiveHarness> {
        None
    }

    fn shown(&self, _cx: &App) -> Option<Shown> {
        None
    }
}

pub type ViewFactory = Rc<dyn Fn(ViewContext, &mut Window, &mut App) -> Box<dyn View>>;
pub type PanelFactory = Rc<dyn Fn(ViewContext, PanelSubject, &mut Window, &mut App) -> Box<dyn View>>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PanelSubject {
    pub project_id: Option<String>,
}

impl PanelSubject {
    pub fn project(id: impl Into<String>) -> Self {
        Self {
            project_id: Some(id.into()),
        }
    }
}

pub type Command = Rc<dyn Fn(&Host)>;
pub type WidgetSet = Rc<dyn Fn(&mut WidgetRegistry)>;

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

    /// In the layout's order, skipping sets this build has no code for.
    pub fn add_widgets(&self, config: &WorkspaceConfig, slot: &str, registry: &mut WidgetRegistry) {
        for reference in config.resolved.slot(slot) {
            if let Some(set) = self.widgets.get(reference) {
                set(registry);
            }
        }
    }

    pub fn take_bindings(&mut self) -> Vec<KeyBinding> {
        std::mem::take(&mut self.bindings)
    }
}

/// Scopes each contribution id from the manifest to the plugin.
pub struct Registrar<'a> {
    plugin: &'static str,
    registry: &'a mut Registry,
}

impl Registrar<'_> {
    fn reference(&self, id: &str) -> String {
        contribution_ref(self.plugin, id)
    }

    pub fn view(
        &mut self,
        id: &str,
        factory: impl Fn(ViewContext, &mut Window, &mut App) -> Box<dyn View> + 'static,
    ) {
        let reference = self.reference(id);
        self.registry.views.insert(reference, Rc::new(factory));
    }

    pub fn tab(
        &mut self,
        id: &str,
        factory: impl Fn(ViewContext, &mut Window, &mut App) -> Box<dyn View> + 'static,
    ) {
        let reference = self.reference(id);
        self.registry.tabs.insert(reference, Rc::new(factory));
    }

    pub fn panel(
        &mut self,
        id: &str,
        factory: impl Fn(ViewContext, PanelSubject, &mut Window, &mut App) -> Box<dyn View> + 'static,
    ) {
        let reference = self.reference(id);
        self.registry.panels.insert(reference, Rc::new(factory));
    }

    /// Its title is the manifest's.
    pub fn command(&mut self, id: &str, run: impl Fn(&Host) + 'static) {
        let reference = self.reference(id);
        self.registry.commands.insert(reference, Rc::new(run));
    }

    pub fn widgets(&mut self, id: &str, add: impl Fn(&mut WidgetRegistry) + 'static) {
        let reference = self.reference(id);
        self.registry.widgets.insert(reference, Rc::new(add));
    }

    pub fn bindings(&mut self, bindings: impl IntoIterator<Item = KeyBinding>) {
        self.registry.bindings.extend(bindings);
    }
}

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
