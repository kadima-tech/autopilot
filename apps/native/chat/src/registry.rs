use crate::clock::ActivityClock;
pub use crate::widgets::{A2uiStore, Reply};
use crate::write::WriteState;
use autopilot_shared::chat::{
    ChatEntry, ChatEntryKind, ChatRef, ChatRole, ConfigurationRequestView, RoleLabels,
};
use autopilot_shared::images::AttachmentRef;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::TranscriptSelection;
use gpui::{AnyElement, App, Entity, Window};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub mod kinds {
    pub const PROMPT: &str = "prompt";
    pub const ANSWER: &str = "answer";
    pub const LINE: &str = "line";
    pub const THINKING: &str = "thinking";
    pub const ACTIVITY: &str = "activity";
    pub const UNKNOWN: &str = "unknown";
}

pub fn entry_kind(entry: &ChatEntry) -> &str {
    match (entry.kind, &entry.widget) {
        (ChatEntryKind::Widget, Some(widget)) => widget.kind.as_str(),
        (ChatEntryKind::Text, _) => match entry.role {
            ChatRole::User => kinds::PROMPT,
            ChatRole::Agent => kinds::ANSWER,
            ChatRole::System => kinds::LINE,
        },
        (ChatEntryKind::Thinking, _) => kinds::THINKING,
        (ChatEntryKind::Activity, _) => kinds::ACTIVITY,
        _ => kinds::UNKNOWN,
    }
}

type Decide = Rc<dyn Fn(&str, &str, &mut Window, &mut App)>;
type KeyAction = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type OpenImages = Rc<dyn Fn(Vec<AttachmentRef>, usize, &mut Window, &mut App)>;

#[derive(Clone)]
pub struct ChatActions {
    pub decide: Decide,
    pub toggle: KeyAction,
    pub answer: KeyAction,
    pub open_images: OpenImages,
    /// Only an explicit click calls this; a new request never changes the input.
    pub begin_config: BeginConfig,
    pub reply: Reply,
    pub a2ui: A2uiStore,
    pub chat: Option<ChatRef>,
}

pub type BeginConfig = Rc<dyn Fn(ConfigurationRequestView, &mut Window, &mut App)>;

pub struct WidgetCx<'a> {
    pub registry: &'a WidgetRegistry,
    pub links: &'a LinkHandler,
    pub write: &'a WriteState,
    pub open_decisions: &'a HashSet<String>,
    pub expanded: &'a HashSet<String>,
    pub actions: &'a ChatActions,
    pub nested: bool,
    pub pinned: bool,
    pub clocks: &'a HashMap<String, Entity<ActivityClock>>,
    pub labels: &'a RoleLabels,
    pub selection: Option<&'a TranscriptSelection>,
}

impl WidgetCx<'_> {
    pub fn render(&self, entry: &ChatEntry, window: &mut Window, cx: &mut App) -> AnyElement {
        self.registry.render(entry, self, window, cx)
    }

    pub fn nested(&self) -> WidgetCx<'_> {
        WidgetCx {
            nested: true,
            ..*self
        }
    }

    pub fn pinned(&self) -> WidgetCx<'_> {
        WidgetCx {
            pinned: true,
            ..*self
        }
    }

    pub fn is_expanded(&self, key: &str) -> bool {
        self.expanded.contains(key)
    }

    pub fn is_open(&self, target: &str) -> bool {
        self.open_decisions.contains(target)
    }
}

pub trait ChatWidget {
    fn kind(&self) -> &'static str;

    fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement;
}

pub struct WidgetRegistry {
    widgets: HashMap<&'static str, Rc<dyn ChatWidget>>,
    fallback: Rc<dyn ChatWidget>,
}

impl WidgetRegistry {
    pub fn new(fallback: impl ChatWidget + 'static) -> Self {
        Self {
            widgets: HashMap::new(),
            fallback: Rc::new(fallback),
        }
    }

    pub fn register(&mut self, widget: impl ChatWidget + 'static) -> &mut Self {
        self.widgets.insert(widget.kind(), Rc::new(widget));
        self
    }

    pub fn with(mut self, widget: impl ChatWidget + 'static) -> Self {
        self.register(widget);
        self
    }

    pub fn resolve(&self, entry: &ChatEntry) -> &dyn ChatWidget {
        self.widgets
            .get(entry_kind(entry))
            .unwrap_or(&self.fallback)
            .as_ref()
    }

    pub fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.resolve(entry).render(entry, ctx, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::chat::{ChatWidgetData, WidgetKind};

    struct Named(&'static str);

    impl ChatWidget for Named {
        fn kind(&self) -> &'static str {
            self.0
        }

        fn render(&self, _: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
            unreachable!("dispatch only")
        }
    }

    fn entry(kind: ChatEntryKind, role: ChatRole, widget: Option<WidgetKind>) -> ChatEntry {
        ChatEntry {
            kind,
            role,
            widget: widget.map(|kind| ChatWidgetData {
                kind,
                data: serde_json::Value::Null,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn entries_dispatch_on_their_widget_kind_or_role() {
        let text = |role| entry(ChatEntryKind::Text, role, None);
        assert_eq!(entry_kind(&text(ChatRole::User)), "prompt");
        assert_eq!(entry_kind(&text(ChatRole::Agent)), "answer");
        assert_eq!(entry_kind(&text(ChatRole::System)), "line");
        assert_eq!(
            entry_kind(&entry(ChatEntryKind::Thinking, ChatRole::Agent, None)),
            "thinking"
        );
        assert_eq!(
            entry_kind(&entry(ChatEntryKind::Activity, ChatRole::Agent, None)),
            "activity"
        );
        assert_eq!(
            entry_kind(&entry(
                ChatEntryKind::Widget,
                ChatRole::System,
                Some(WidgetKind::RunStatus)
            )),
            "run.status"
        );
        assert_eq!(
            entry_kind(&entry(ChatEntryKind::Widget, ChatRole::System, None)),
            "unknown"
        );
    }

    #[test]
    fn the_registry_falls_back_and_later_registrations_win() {
        let mut registry = WidgetRegistry::new(Named("fallback"))
            .with(Named("approval"))
            .with(Named("prompt"));
        let approval = entry(
            ChatEntryKind::Widget,
            ChatRole::System,
            Some(WidgetKind::Approval),
        );
        let novel = entry(
            ChatEntryKind::Widget,
            ChatRole::System,
            Some(WidgetKind::Other("board.card".into())),
        );
        assert_eq!(registry.resolve(&approval).kind(), "approval");
        assert_eq!(registry.resolve(&novel).kind(), "fallback");
        registry.register(Named("board.card"));
        assert_eq!(registry.resolve(&novel).kind(), "board.card");
        assert_eq!(
            registry
                .resolve(&entry(ChatEntryKind::Text, ChatRole::User, None))
                .kind(),
            "prompt"
        );
    }
}
