//! The window's navigation: an All Projects view at the top, and a Project
//! view whose sub-views come from that project's stored workflow
//! ([`crate::projects::workflow`]).
//!
//! - The strip's first tab is All Projects. Its views toggle offers the
//!   portfolio and All Work (every project's workstreams), the views the
//!   layout routes `project.close` and `workstream.open` to.
//! - A project tab's toggle lists the project's workflow nodes in order, each
//!   shown by the view its node names. The Project Lead (Planning) is always
//!   among them; a project whose workflow is not read yet, or cannot be read,
//!   has the default one (Planning, Engineering, Design and Canvas).
//!
//! A sub-view is the layout's view for the node's contribution when the
//! layout has one (so it keeps its id, title override and shortcut), else an
//! entry made here whose id is the contribution itself, so one view of each
//! kind serves every project and a view the layout leaves out (Canvas, by
//! default) still opens.

use crate::layout::{LayoutView, WorkspaceConfig};
use crate::projects::workflow::{default_project_workflow, ProjectWorkflow};
use std::collections::{BTreeMap, HashMap};

/// The strip's first tab, and the portfolio's name in its toggle.
pub const ALL_PROJECTS: &str = "All Projects";
/// Every project's workstreams, in the All Projects toggle.
pub const ALL_WORK: &str = "All Work";

/// One entry of the views toggle.
#[derive(Debug, Clone, PartialEq)]
pub struct NavView {
    /// The layout entry that shows it; `entry.id` is its route id.
    pub entry: LayoutView,
    pub title: String,
    /// The workflow node it comes from, for a project's sub-view.
    pub node: Option<String>,
    /// The Project Lead's sub-view (Planning).
    pub lead: bool,
}

impl NavView {
    pub fn id(&self) -> &str {
        &self.entry.id
    }
}

/// The view that shows `contribution`: the layout's main view for it, else an
/// entry keyed by the contribution.
fn entry_for(config: &WorkspaceConfig, contribution: &str) -> LayoutView {
    config
        .resolved
        .main_views()
        .find(|view| view.contribution == contribution)
        .cloned()
        .unwrap_or_else(|| LayoutView::main(contribution, contribution))
}

/// Whether the plugin is installed and switched off. A plugin the
/// configuration does not list is not known to be off.
fn disabled(config: &WorkspaceConfig, plugin: &str) -> bool {
    config
        .plugins
        .iter()
        .any(|installed| installed.manifest.id == plugin && !installed.enabled)
}

/// A project's sub-views, in the workflow's order. A node whose plugin is
/// switched off is left out, except the lead: Planning is never missing.
pub fn project_views(workflow: &ProjectWorkflow, config: &WorkspaceConfig) -> Vec<NavView> {
    let mut views: Vec<NavView> = Vec::new();
    let lead_missing = workflow.lead().is_none();
    let fallback = default_project_workflow();
    let lead = fallback.lead().filter(|_| lead_missing);
    for node in lead.into_iter().chain(workflow.ordered_nodes()) {
        if !node.lead && disabled(config, &node.plugin) {
            continue;
        }
        let entry = entry_for(config, &node.view);
        if views.iter().any(|view| view.entry.id == entry.id) {
            continue;
        }
        views.push(NavView {
            entry,
            title: node.title.clone(),
            node: Some(node.id.clone()),
            lead: node.lead,
        });
    }
    views
}

/// The All Projects toggle: the portfolio, then All Work. `portfolio` and
/// `all_work` are the intents the layout routes to them.
pub fn top_level_views(config: &WorkspaceConfig, portfolio: &str, all_work: &str) -> Vec<NavView> {
    let mut views: Vec<NavView> = Vec::new();
    for (intent, title) in [(portfolio, ALL_PROJECTS), (all_work, ALL_WORK)] {
        let Some(entry) = config.resolved.intent_view(intent) else {
            continue;
        };
        if views.iter().any(|view| view.entry.id == entry.id) {
            continue;
        }
        views.push(NavView {
            entry: entry.clone(),
            title: title.to_owned(),
            node: None,
            lead: false,
        });
    }
    views
}

/// Where a scope opens: `remembered` when it is still one of `views`, else
/// the lead, else the first.
pub fn start_view<'a>(views: &'a [NavView], remembered: Option<&str>) -> Option<&'a NavView> {
    remembered
        .and_then(|id| views.iter().find(|view| view.id() == id))
        .or_else(|| views.iter().find(|view| view.lead))
        .or_else(|| views.first())
}

/// The sub-view `id` names: by route id, or by workflow node id (so
/// `--screen canvas` finds the Canvas sub-view the layout does not list).
pub fn find<'a>(views: &'a [NavView], id: &str) -> Option<&'a NavView> {
    views
        .iter()
        .find(|view| view.id() == id)
        .or_else(|| views.iter().find(|view| view.node.as_deref() == Some(id)))
}

/// The toggle's entries and the selected one. A view an intent showed that
/// the scope does not list (a workstream opened in a project without
/// Engineering) is added at the end while it is on show, so the toggle always
/// says where the window is.
pub fn toggle(mut views: Vec<NavView>, active: Option<NavView>) -> (Vec<NavView>, Option<usize>) {
    let Some(active) = active else {
        return (views, None);
    };
    let selected = match views.iter().position(|view| view.id() == active.id()) {
        Some(index) => index,
        None => {
            views.push(active);
            views.len() - 1
        }
    };
    (views, Some(selected))
}

/// Each project's workflow as last read. A project not read yet has the default.
#[derive(Debug, Clone, Default)]
pub struct ProjectWorkflows {
    read: HashMap<String, ProjectWorkflow>,
}

impl ProjectWorkflows {
    pub fn get(&self, project: &str) -> &ProjectWorkflow {
        self.read.get(project).unwrap_or_else(|| default_project_workflow())
    }

    pub fn is_read(&self, project: &str) -> bool {
        self.read.contains_key(project)
    }

    /// Record a read. `true` when the project's sub-views may have changed.
    pub fn set(&mut self, project: &str, workflow: ProjectWorkflow) -> bool {
        let changed = self.get(project) != &workflow;
        self.read.insert(project.to_owned(), workflow);
        changed
    }

    /// Every workflow known, the default included: what a view id may be
    /// resolved against.
    pub fn all(&self) -> impl Iterator<Item = &ProjectWorkflow> {
        std::iter::once(default_project_workflow()).chain(self.read.values())
    }
}

/// The sub-view each project showed last, by project id: what its tab opens on.
pub type RememberedViews = BTreeMap<String, String>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::InstalledPlugin;
    use serde_json::json;

    fn workflow(nodes: serde_json::Value) -> ProjectWorkflow {
        autopilot_contracts::parse(&json!({ "version": 1, "name": "Mine", "nodes": nodes })).unwrap()
    }

    fn node(id: &str, order: i64, lead: bool) -> serde_json::Value {
        json!({ "id": id, "title": id.to_uppercase(), "plugin": format!("autopilot.{id}"), "view": format!("autopilot.{id}/view"), "order": order, "lead": lead })
    }

    fn ids(views: &[NavView]) -> Vec<&str> {
        views.iter().map(NavView::id).collect()
    }

    #[test]
    fn the_default_workflow_reaches_planning_engineering_design_and_canvas() {
        let config = WorkspaceConfig::default();
        let views = project_views(default_project_workflow(), &config);
        // Planning, Engineering and Design keep their layout ids; Canvas is
        // off the default layout and opens by its contribution.
        assert_eq!(ids(&views), ["planning", "engineering", "design", "autopilot.canvas/view"]);
        let titles: Vec<&str> = views.iter().map(|view| view.title.as_str()).collect();
        assert_eq!(titles, ["Planning", "Engineering", "Design", "Canvas"]);
        assert!(views[0].lead && views.iter().filter(|view| view.lead).count() == 1);
        assert_eq!(views[0].entry.shortcut.as_deref(), Some("cmd-2"), "the layout's entry is kept");
    }

    #[test]
    fn two_workflows_give_two_sets_of_sub_views() {
        let config = WorkspaceConfig::default();
        let lean = workflow(json!([node("engineering", 1, false), node("planning", 0, true)]));
        let design = workflow(json!([node("planning", 0, true), node("design", 1, false), node("canvas", 2, false)]));
        assert_eq!(ids(&project_views(&lean, &config)), ["planning", "engineering"]);
        assert_eq!(ids(&project_views(&design, &config)), ["planning", "design", "autopilot.canvas/view"]);
    }

    #[test]
    fn planning_is_never_missing() {
        let mut config = WorkspaceConfig::default();
        for plugin in &mut config.plugins {
            plugin.enabled = false;
        }
        let views = project_views(default_project_workflow(), &config);
        assert_eq!(ids(&views), ["planning", "autopilot.canvas/view"], "switched-off plugins go, the lead stays");
        assert!(views[0].lead);
        // A lead that is not Planning's view still leads.
        let other = workflow(json!([node("design", 0, true)]));
        assert_eq!(ids(&project_views(&other, &config)), ["design"]);
    }

    #[test]
    fn a_switched_off_plugin_hides_its_node_and_an_unlisted_one_does_not() {
        let mut config = WorkspaceConfig::default();
        config.plugins.push(InstalledPlugin {
            manifest: crate::layout::PluginManifest { id: "autopilot.canvas".into(), ..Default::default() },
            enabled: false,
            ..Default::default()
        });
        assert_eq!(
            ids(&project_views(default_project_workflow(), &config)),
            ["planning", "engineering", "design"]
        );
    }

    #[test]
    fn two_nodes_on_one_view_show_it_once() {
        let config = WorkspaceConfig::default();
        let doubled = workflow(json!([
            node("planning", 0, true),
            { "id": "eng", "title": "Build", "plugin": "autopilot.engineering", "view": "autopilot.engineering/view", "order": 1 },
            { "id": "eng2", "title": "Again", "plugin": "autopilot.engineering", "view": "autopilot.engineering/view", "order": 2 },
        ]));
        let views = project_views(&doubled, &config);
        assert_eq!(ids(&views), ["planning", "engineering"]);
        assert_eq!(views[1].title, "Build", "the node's title names the sub-view");
    }

    #[test]
    fn all_projects_offers_the_portfolio_and_all_work() {
        let config = WorkspaceConfig::default();
        let views = top_level_views(&config, "project.close", "workstream.open");
        assert_eq!(ids(&views), ["projects", "engineering"]);
        let titles: Vec<&str> = views.iter().map(|view| view.title.as_str()).collect();
        assert_eq!(titles, [ALL_PROJECTS, ALL_WORK]);
        assert!(top_level_views(&config, "nothing", "none").is_empty());
    }

    #[test]
    fn a_scope_opens_where_it_was_left_else_on_its_lead() {
        let config = WorkspaceConfig::default();
        let views = project_views(default_project_workflow(), &config);
        assert_eq!(start_view(&views, Some("design")).map(NavView::id), Some("design"));
        assert_eq!(start_view(&views, Some("gone")).map(NavView::id), Some("planning"));
        assert_eq!(start_view(&views, None).map(NavView::id), Some("planning"));
        let top = top_level_views(&config, "project.close", "workstream.open");
        assert_eq!(start_view(&top, None).map(NavView::id), Some("projects"), "no lead: the first");
        assert_eq!(find(&views, "canvas").map(NavView::id), Some("autopilot.canvas/view"));
        assert_eq!(find(&views, "engineering").map(NavView::id), Some("engineering"));
    }

    #[test]
    fn the_toggle_shows_a_view_the_scope_does_not_list_while_it_is_on_show() {
        let config = WorkspaceConfig::default();
        let lean = workflow(json!([node("planning", 0, true)]));
        let views = project_views(&lean, &config);
        let engineering = NavView {
            entry: LayoutView::main("engineering", "autopilot.engineering/view"),
            title: "Engineering".into(),
            node: None,
            lead: false,
        };
        let (shown, selected) = toggle(views.clone(), Some(engineering));
        assert_eq!(ids(&shown), ["planning", "engineering"]);
        assert_eq!(selected, Some(1));
        let (shown, selected) = toggle(views.clone(), Some(views[0].clone()));
        assert_eq!((ids(&shown), selected), (vec!["planning"], Some(0)));
        assert_eq!(toggle(views, None).1, None);
    }

    #[test]
    fn workflows_fall_back_to_the_default_until_read() {
        let mut workflows = ProjectWorkflows::default();
        assert_eq!(workflows.get("p1"), default_project_workflow());
        assert!(!workflows.is_read("p1"));
        assert!(!workflows.set("p1", default_project_workflow().clone()), "the default read back changes nothing");
        assert!(workflows.is_read("p1"));
        let lean = workflow(json!([node("planning", 0, true)]));
        assert!(workflows.set("p1", lean.clone()));
        assert!(!workflows.set("p1", lean));
        assert_eq!(workflows.all().count(), 2);
    }
}
