//! Widgets render chat entries; the registry picks one per entry.
//!
//! Every entry dispatches on one kind: a widget entry on its `WidgetKind`,
//! the rest on [`kinds`] (prompt, answer, line, thinking, activity). A
//! feature registers the widgets it needs on top of the built-ins, and
//! anything without a widget gets the fallback, so an unknown kind still
//! shows up instead of vanishing.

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

/// Dispatch kinds for entries that are not widgets.
pub mod kinds {
    pub const PROMPT: &str = "prompt";
    pub const ANSWER: &str = "answer";
    pub const LINE: &str = "line";
    pub const THINKING: &str = "thinking";
    pub const ACTIVITY: &str = "activity";
    pub const UNKNOWN: &str = "unknown";
}

/// The kind an entry dispatches on.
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

/// What a widget can ask its chat to do.
#[derive(Clone)]
pub struct ChatActions {
    /// Resolve a target (`ChatSource::decide`).
    pub decide: Decide,
    /// Expand or collapse the entry with this key.
    pub toggle: KeyAction,
    /// Focus the composer to answer this question.
    pub answer: KeyAction,
    /// Open the image viewer on a gallery at an index.
    pub open_images: OpenImages,
    /// Open the protected reply for one configuration request. Only an
    /// explicit click takes this path; a new request never changes the input.
    pub begin_config: BeginConfig,
    /// Send text as the user's message: how an A2UI widget returns input.
    pub reply: Reply,
    /// The A2UI widget views, kept across renders.
    pub a2ui: A2uiStore,
    /// The chat this is, so a failed call can be reported with where it
    /// happened. `None` for a fixture.
    pub chat: Option<ChatRef>,
}

pub type BeginConfig = Rc<dyn Fn(ConfigurationRequestView, &mut Window, &mut App)>;

/// Everything a widget needs to render one entry.
pub struct WidgetCx<'a> {
    pub registry: &'a WidgetRegistry,
    pub links: &'a LinkHandler,
    pub write: &'a WriteState,
    pub open_decisions: &'a HashSet<String>,
    pub expanded: &'a HashSet<String>,
    pub actions: &'a ChatActions,
    /// Rendering inside another entry (an expanded activity group).
    pub nested: bool,
    /// Rendering in the pinned area above the composer, where actionable
    /// items take their full card; the transcript keeps a one-line record.
    pub pinned: bool,
    /// Live elapsed times, one per activity entry and running tool call, owned by the chat view
    /// so a tick repaints only that row.
    pub clocks: &'a HashMap<String, Entity<ActivityClock>>,
    /// Which entries carry a speaker label, and which.
    pub labels: &'a RoleLabels,
    /// The transcript's text selection, where the surface offers one.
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
    /// The kind this widget renders (`approval`, `run.status`, `prompt`…).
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

    /// Add `widget` for its kind, replacing any widget registered before.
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
