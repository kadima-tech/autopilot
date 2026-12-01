//! The tabs other plugins contribute into a view's slot. The view that owns
//! the slot shows them after its own tabs, in the layout's order, and each is
//! created the first time it is opened.

use autopilot_plugin::{View, ViewContext};
use autopilot_shared::layout::{contribution_ref, ContributedTab, WorkspaceConfig};
use autopilot_shared::stream::StreamMessage;
use gpui::{AnyView, App, Window};
use std::collections::HashMap;

#[derive(Default)]
pub struct OtherTabs {
    /// Absent for a screen built without a host, which has no other tabs.
    context: Option<ViewContext>,
    slot: String,
    plugin: &'static str,
    tabs: Vec<ContributedTab>,
    /// The contributed tab on show, when one is rather than the view's own.
    open: Option<String>,
    views: HashMap<String, Box<dyn View>>,
}

impl OtherTabs {
    pub fn new(context: ViewContext, plugin: &'static str, slot: &str) -> Self {
        Self {
            context: Some(context),
            slot: contribution_ref(plugin, slot),
            plugin,
            ..Default::default()
        }
    }

    /// Follow the layout. Returns whether the tabs changed. A tab the layout
    /// dropped is closed, and its view with it.
    pub fn sync(&mut self, config: &WorkspaceConfig) -> bool {
        let Some(context) = &self.context else {
            return false;
        };
        let tabs: Vec<ContributedTab> = config
            .contributed_tabs(&self.slot, self.plugin)
            .into_iter()
            .filter(|tab| context.registry.has_tab(&tab.reference))
            .collect();
        if tabs == self.tabs {
            return false;
        }
        self.views
            .retain(|reference, _| tabs.iter().any(|tab| &tab.reference == reference));
        if self
            .open
            .as_ref()
            .is_some_and(|open| !self.views.contains_key(open))
        {
            self.open = None;
        }
        self.tabs = tabs;
        true
    }

    pub fn titles(&self) -> impl Iterator<Item = String> + '_ {
        self.tabs.iter().map(|tab| tab.title.clone())
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// The position of the contributed tab on show among the contributed tabs.
    pub fn selected(&self) -> Option<usize> {
        let open = self.open.as_ref()?;
        self.tabs.iter().position(|tab| &tab.reference == open)
    }

    /// Show the contributed tab `reference` when the layout lists it.
    /// Returns whether it did.
    pub fn open_reference(&mut self, reference: &str, window: &mut Window, cx: &mut App) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| tab.reference == reference) else {
            return false;
        };
        self.open(index, window, cx);
        self.selected() == Some(index)
    }

    /// Show the contributed tab at `index`, creating it on first use.
    pub fn open(&mut self, index: usize, window: &mut Window, cx: &mut App) {
        let (Some(tab), Some(context)) = (self.tabs.get(index), &self.context) else {
            return;
        };
        let reference = tab.reference.clone();
        if !self.views.contains_key(&reference) {
            let Some(view) = context
                .registry
                .create_tab(&reference, context.clone(), window, cx)
            else {
                return;
            };
            self.views.insert(reference.clone(), view);
        }
        self.open = Some(reference);
    }

    /// The title of the contributed tab on show.
    pub fn title(&self) -> Option<String> {
        Some(self.tabs.get(self.selected()?)?.title.clone())
    }

    /// Back to the view's own tabs.
    pub fn close(&mut self) {
        self.open = None;
    }

    /// The contributed tab on show, in place of the view's own tab body.
    pub fn element(&self) -> Option<AnyView> {
        Some(self.views.get(self.open.as_ref()?)?.element())
    }

    pub fn on_stream(&self, message: &StreamMessage, cx: &mut App) {
        for view in self.views.values() {
            view.on_stream(message, cx);
        }
    }
}
