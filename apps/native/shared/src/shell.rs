use crate::layout::WorkspaceConfig;
use crate::navigation::{self, NavView};
use crate::panel_sizes::panels::SHELL_SIDEBAR;
use crate::projects::workflow::{default_project_workflow, ProjectWorkflow};
use crate::projects::workflow_editor;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShellKind {
    Classic,
    #[default]
    Tree,
}

impl ShellKind {
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "classic" => Some(Self::Classic),
            "tree" => Some(Self::Tree),
            _ => None,
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Classic => Self::Tree,
            Self::Tree => Self::Classic,
        }
    }

    pub fn switch_label(self) -> &'static str {
        match self {
            Self::Classic => "Use the New Layout",
            Self::Tree => "Use the Classic Layout",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShellState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen: Option<ShellKind>,
    pub folds: BTreeMap<String, bool>,
}

impl ShellState {
    pub fn kind(&self) -> ShellKind {
        self.chosen.unwrap_or_default()
    }
}

pub const MIN_WINDOW: (f32, f32) = (900., 560.);

/// The points a page keeps before the sidebar beside it gives way.
pub const PAGE_MIN: f32 = 860.;

/// How wide the sidebar stands beside the page, or `None` when it has to be opened over it.
pub fn docked_sidebar(window: f32, wanted: f32) -> Option<f32> {
    let room = window - PAGE_MIN;
    (room >= SHELL_SIDEBAR.min).then(|| wanted.min(room))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub key: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRef {
    Workstream(String),
    Breakout(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    pub pages: Vec<Page>,
    pub page: Option<String>,
    pub agent: Option<AgentRef>,
    pub title: Option<String>,
}

pub const CONVERSATION: &str = "conversation";
pub const BOARD: &str = "board";
const CANVAS_NODE: &str = "canvas";

#[derive(Debug, Clone, PartialEq)]
pub struct ShellTab {
    pub title: String,
    pub view: NavView,
    pub page: Option<&'static str>,
}

fn fixed(title: &str, view: NavView, page: Option<&'static str>) -> ShellTab {
    ShellTab { title: title.to_owned(), view, page }
}

pub fn tabs(workflow: &ProjectWorkflow, config: &WorkspaceConfig, manager: &str) -> Vec<ShellTab> {
    let standard = navigation::project_views(default_project_workflow(), config);
    let mut tabs = Vec::new();
    let lead = navigation::intent_target(default_project_workflow(), config, manager);
    if let Some(manager) = lead.and_then(|id| navigation::find(&standard, &id).cloned()) {
        tabs.push(fixed("Conversation", manager.clone(), Some(CONVERSATION)));
        tabs.push(fixed("Board", manager, Some(BOARD)));
    }
    if let Some(canvas) = navigation::find(&standard, CANVAS_NODE) {
        tabs.push(fixed("Canvas", canvas.clone(), None));
    }
    if let Some(editor) = navigation::find(&standard, workflow_editor::VIEW_ID) {
        tabs.push(fixed(workflow_editor::TITLE, editor.clone(), None));
    }
    let own = navigation::project_views(workflow, config).into_iter().filter(|view| navigation::find(&standard, view.id()).is_none());
    tabs.extend(own.map(|view| ShellTab { title: view.title.clone(), view, page: None }));
    tabs
}

pub fn views(tabs: &[ShellTab], steps: Vec<NavView>) -> Vec<NavView> {
    let mut views: Vec<NavView> = Vec::new();
    for view in tabs.iter().map(|tab| tab.view.clone()).chain(steps) {
        if navigation::find(&views, view.id()).is_none() {
            views.push(view);
        }
    }
    views
}

pub fn selected_tab(tabs: &[ShellTab], view: &str, place: &Place) -> Option<usize> {
    let on = |tab: &&ShellTab| tab.view.id() == view && tab.page.is_none_or(|page| place.page.as_deref() == Some(page));
    tabs.iter().position(|tab| on(&tab)).or_else(|| (!tabs.is_empty()).then_some(0))
}

pub fn untabbed(workflow: &ProjectWorkflow, config: &WorkspaceConfig, tabs: &[ShellTab]) -> Vec<Page> {
    navigation::project_views(workflow, config)
        .into_iter()
        .filter(|view| tabs.iter().all(|tab| tab.view.id() != view.id()))
        .map(|view| Page { key: view.id().to_owned(), title: view.title })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    /// What is open besides the project manager; `None` on the project manager's own conversation.
    pub title: Option<String>,
}

pub fn crumb(tabs: &[ShellTab], view: &str, view_title: &str, place: &Place) -> Option<Crumb> {
    let ix = selected_tab(tabs, view, place)?;
    if tabs[ix].page != Some(CONVERSATION) {
        return None;
    }
    if tabs[ix].view.id() != view {
        return Some(Crumb { title: Some(place.title.clone().unwrap_or_else(|| view_title.to_owned())) });
    }
    if place.page.as_deref() == Some(CONVERSATION) {
        return Some(Crumb { title: None });
    }
    let page = place.pages.iter().find(|page| Some(&page.key) == place.page.as_ref()).map(|page| page.title.clone());
    Some(Crumb { title: place.title.clone().or(page) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MANAGER: &str = "pm.open";

    fn workflow(nodes: serde_json::Value) -> ProjectWorkflow {
        autopilot_contracts::parse(&json!({ "version": 1, "name": "Mine", "nodes": nodes })).unwrap()
    }

    fn node(id: &str, title: &str, plugin: &str, order: i64) -> serde_json::Value {
        json!({ "id": id, "title": title, "plugin": plugin, "view": format!("{plugin}/view"), "order": order, "lead": order == 0 })
    }

    fn titles(tabs: &[ShellTab]) -> Vec<&str> {
        tabs.iter().map(|tab| tab.title.as_str()).collect()
    }

    fn page(key: &str) -> Place {
        Place { pages: vec![Page { key: "notes".into(), title: "Notes".into() }], page: Some(key.into()), ..Default::default() }
    }

    #[test]
    fn the_sidebar_shrinks_and_then_gives_way_so_the_page_keeps_its_width() {
        let wide = SHELL_SIDEBAR.default;
        assert_eq!(docked_sidebar(1320., wide), Some(wide));
        assert_eq!(docked_sidebar(1140., wide), Some(280.));
        assert_eq!(docked_sidebar(1100., wide), Some(SHELL_SIDEBAR.min));
        for window in [1099., 1000., MIN_WINDOW.0] {
            assert_eq!(docked_sidebar(window, wide), None, "{window}");
        }
        assert_eq!(docked_sidebar(1320., SHELL_SIDEBAR.max), Some(460.), "a sidebar the user made wide shrinks too");
        for window in 900..1600 {
            let sidebar = docked_sidebar(window as f32, SHELL_SIDEBAR.max).unwrap_or(0.);
            assert!(window as f32 - sidebar >= PAGE_MIN, "{window}");
        }
    }

    #[test]
    fn a_project_without_steps_of_its_own_has_the_four_fixed_tabs() {
        let config = WorkspaceConfig::default();
        assert_eq!(titles(&tabs(default_project_workflow(), &config, MANAGER)), ["Conversation", "Board", "Canvas", "Workflow"]);
        let lean = workflow(json!([node("planning", "Planning", "autopilot.planning", 0)]));
        assert_eq!(titles(&tabs(&lean, &config, MANAGER)), ["Conversation", "Board", "Canvas", "Workflow"], "a step that was left out changes nothing");
    }

    #[test]
    fn each_step_with_its_own_view_adds_a_tab_after_the_fixed_ones() {
        let config = WorkspaceConfig::default();
        let custom = workflow(json!([
            node("planning", "Planning", "autopilot.planning", 0),
            node("legal", "Legal check", "acme.legal", 1),
            { "id": "bot", "title": "Quiet bot", "plugin": "acme.bot", "agent": "acme.bot/agent", "order": 2, "lead": false },
            node("engineering", "Build", "autopilot.engineering", 3),
            node("copy", "Copy desk", "acme.copy", 4),
        ]));
        let tabs = tabs(&custom, &config, MANAGER);
        assert_eq!(titles(&tabs), ["Conversation", "Board", "Canvas", "Workflow", "Legal check", "Copy desk"]);
        assert_eq!(tabs[4].view.id(), "acme.legal/view");
        let hidden: Vec<String> = untabbed(&custom, &config, &tabs).into_iter().map(|page| page.title).collect();
        assert_eq!(hidden, ["Build"], "a step without a view is not listed");
        let lean = workflow(json!([node("engineering", "Build", "autopilot.engineering", 0)]));
        let steps = navigation::project_views(&lean, &config);
        let shown = views(&super::tabs(&lean, &config, MANAGER), steps);
        let ids: Vec<&str> = shown.iter().map(NavView::id).collect();
        assert_eq!(ids, ["planning", "autopilot.canvas/view", "workflow", "engineering"], "a tab's view is there even when the workflow leaves its step out");
    }

    #[test]
    fn the_lit_tab_follows_the_page_and_agents_belong_to_the_conversation() {
        let config = WorkspaceConfig::default();
        let tabs = tabs(default_project_workflow(), &config, MANAGER);
        let lit = |view: &str, place: &Place| selected_tab(&tabs, view, place).map(|ix| tabs[ix].title.as_str());
        assert_eq!(lit("planning", &page("conversation")), Some("Conversation"));
        assert_eq!(lit("planning", &page("board")), Some("Board"));
        assert_eq!(lit("planning", &page("notes")), Some("Conversation"));
        assert_eq!(lit("engineering", &Place::default()), Some("Conversation"));
        assert_eq!(lit("workflow", &Place::default()), Some("Workflow"));
        assert_eq!(selected_tab(&[], "projects", &Place::default()), None);
    }

    #[test]
    fn the_breadcrumb_names_what_is_open_under_the_project_manager() {
        let config = WorkspaceConfig::default();
        let tabs = tabs(default_project_workflow(), &config, MANAGER);
        let at = |view: &str, place: &Place| crumb(&tabs, view, "Engineering", place);
        assert_eq!(at("planning", &page("conversation")), Some(Crumb { title: None }));
        assert_eq!(at("planning", &page("notes")), Some(Crumb { title: Some("Notes".into()) }));
        assert_eq!(at("planning", &page("board")), None);
        assert_eq!(at("workflow", &Place::default()), None);
        assert_eq!(at("engineering", &Place::default()), Some(Crumb { title: Some("Engineering".into()) }));
        let agent = Place { title: Some("Staging tests".into()), ..Default::default() };
        assert_eq!(at("engineering", &agent), Some(Crumb { title: Some("Staging tests".into()) }));
    }

    #[test]
    fn everyone_gets_the_new_layout_until_they_choose_the_classic_one() {
        let read = |saved: serde_json::Value| serde_json::from_value::<ShellState>(saved).unwrap();
        assert_eq!(read(json!({})).kind(), ShellKind::Tree, "a fresh start");
        let unasked = read(json!({ "kind": "classic", "folds": { "p1": false } }));
        assert_eq!(unasked.kind(), ShellKind::Tree, "a saved former default is not a choice");
        assert_eq!(unasked.folds.get("p1"), Some(&false));
        let kept = serde_json::to_value(ShellState::default()).unwrap();
        assert!(kept.get("chosen").is_none(), "following the default is not saved as a choice");
        for kind in [ShellKind::Classic, ShellKind::Tree] {
            let saved = ShellState { chosen: Some(kind), folds: [("p1".to_owned(), false)].into_iter().collect() };
            let again = read(serde_json::to_value(&saved).unwrap());
            assert_eq!((again.kind(), &again), (kind, &saved));
            assert_eq!(kind.other().other(), kind);
            assert_eq!(ShellKind::parse(serde_json::to_value(kind).unwrap().as_str().unwrap()), Some(kind));
        }
    }
}
