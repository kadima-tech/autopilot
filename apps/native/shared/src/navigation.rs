//! The window's navigation: an All Projects view at the top, and a Project
//! view whose sub-views come from that project's stored workflow
//! ([`crate::projects::workflow`]).
//!
//! - The strip's first tab is All Projects. Its views toggle offers the
//!   portfolio and All Work (every project's workstreams), the views the
//!   layout routes `project.close` and `workstream.open` to.
//! - A project tab's toggle lists the project's workflow nodes in order, each
//!   shown by the view its node names, then the Workflow editor. A project
//!   that has not saved a workflow, or whose workflow is not read yet, uses
//!   the default (Planning leading Engineering, Design and Canvas). A saved
//!   workflow lists only its own nodes.
//!
//! A sub-view is the layout's view for the node's contribution when the
//! layout has one (so it keeps its id, title override and shortcut), else an
//! entry made here whose id is the contribution itself, so one view of each
//! kind serves every project and a view the layout leaves out (Canvas, by
//! default) still opens.

use crate::layout::{LayoutView, WorkspaceConfig, KIND_NODE, KIND_VIEW};
use crate::projects::workflow::{default_project_workflow, ProjectWorkflow};
use crate::projects::workflow_editor;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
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

fn opened_view<'a>(config: &WorkspaceConfig, node: &'a ProjectWorkflowNode) -> Option<&'a str> {
    let view = node.view.as_deref().filter(|view| !view.is_empty())?;
    if config.resolved.main_views().any(|entry| entry.contribution == view) {
        return Some(view);
    }
    let mut known = false;
    let mut is_view = false;
    for plugin in &config.plugins {
        for contribution in &plugin.manifest.contributes {
            if format!("{}/{}", plugin.manifest.id, contribution.id) != view {
                continue;
            }
            known = true;
            if contribution.kind == KIND_VIEW {
                is_view = true;
            }
        }
    }
    if is_view {
        return Some(view);
    }
    if known || node.agent.as_deref() == Some(view) {
        return None;
    }
    Some(view)
}

/// A project's sub-views, in the workflow's order. Only nodes the project
/// listed are shown. A node whose plugin is switched off is left out, and
/// nothing is added in its place.
pub fn project_views(workflow: &ProjectWorkflow, config: &WorkspaceConfig) -> Vec<NavView> {
    let mut views: Vec<NavView> = Vec::new();
    let lead_id = workflow.entry.as_deref().or_else(|| workflow.lead().map(|node| node.id.as_str()));
    for node in workflow.ordered_nodes() {
        // A container with no screen, such as review, is a step and not a tab.
        let Some(view) = opened_view(config, node) else {
            continue;
        };
        if disabled(config, &node.plugin) {
            continue;
        }
        let entry = entry_for(config, view);
        if views.iter().any(|view| view.entry.id == entry.id) {
            continue;
        }
        views.push(NavView {
            entry,
            title: node.title.clone(),
            node: Some(node.id.clone()),
            lead: lead_id == Some(node.id.as_str()),
        });
    }
    if !views.iter().any(|view| view.id() == workflow_editor::VIEW_ID) {
        views.push(NavView {
            entry: workflow_editor::nav_entry(),
            title: workflow_editor::TITLE.into(),
            node: None,
            lead: false,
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

/// The toggle's entries and the selected one. A view the workflow did not
/// list is not added: the toggle shows the project's nodes and nothing else.
pub fn toggle(views: Vec<NavView>, active: Option<NavView>) -> (Vec<NavView>, Option<usize>) {
    let selected = active.as_ref().and_then(|active| views.iter().position(|view| view.id() == active.id()));
    (views, selected)
}

fn node_handles(config: &WorkspaceConfig, node: &ProjectWorkflowNode) -> Vec<String> {
    let mut handles = Vec::new();
    for plugin in config.plugins.iter().filter(|plugin| plugin.manifest.id == node.plugin) {
        for contribution in &plugin.manifest.contributes {
            let reference = format!("{}/{}", plugin.manifest.id, contribution.id);
            let view = node.view.as_deref();
            let is_node = contribution.kind == KIND_NODE
                && ((view.is_some() && contribution.view.as_deref() == view) || node.agent.as_deref() == Some(reference.as_str()));
            let is_view = view.is_some_and(|view| reference == view);
            if is_node || is_view {
                handles.extend(contribution.handles.iter().cloned());
            }
        }
    }
    handles
}

/// The sub-view a project's workflow gives `intent`, when one of its nodes handles it.
pub fn intent_target(workflow: &ProjectWorkflow, config: &WorkspaceConfig, intent: &str) -> Option<String> {
    project_views(workflow, config).into_iter().find(|view| {
        let Some(node_id) = view.node.as_deref() else { return false };
        let Some(node) = workflow.nodes.iter().find(|node| node.id == node_id) else { return false };
        node_handles(config, node).iter().any(|handle| handle == intent)
    }).map(|view| view.id().to_owned())
}

/// Whether any installed node container receives `intent`. Layout intents that
/// are not a node's are unaffected.
pub fn is_node_intent(config: &WorkspaceConfig, intent: &str) -> bool {
    config.plugins.iter().any(|plugin| {
        plugin.manifest.contributes.iter().any(|contribution| contribution.kind == KIND_NODE && contribution.handles.iter().any(|handle| handle == intent))
    })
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
    use crate::layout::{InstalledPlugin, PluginContribution, PluginManifest, KIND_NODE, KIND_VIEW};
    use crate::projects::workflow::default_project_workflow;
    use serde_json::json;

    fn workflow(nodes: serde_json::Value) -> ProjectWorkflow {
        autopilot_contracts::parse(&json!({ "version": 1, "name": "Mine", "nodes": nodes })).unwrap()
    }

    fn node(id: &str, order: i64, lead: bool) -> serde_json::Value {
        json!({ "id": id, "title": id.to_uppercase(), "plugin": format!("autopilot.{id}"), "view": format!("autopilot.{id}/view"), "order": order, "lead": lead })
    }

    fn installed_node(plugin: &str, id: &str, title: &str) -> InstalledPlugin {
        InstalledPlugin {
            enabled: true,
            manifest: PluginManifest {
                id: plugin.into(),
                contributes: vec![PluginContribution {
                    id: id.into(),
                    kind: KIND_NODE.into(),
                    title: title.into(),
                    ..PluginContribution::default()
                }],
                ..PluginManifest::default()
            },
            ..InstalledPlugin::default()
        }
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
        assert_eq!(ids(&views), ["planning", "engineering", "design", "autopilot.canvas/view", "workflow"]);
        let titles: Vec<&str> = views.iter().map(|view| view.title.as_str()).collect();
        assert_eq!(titles, ["Planning", "Engineering", "Design", "Canvas", "Workflow"]);
        assert!(views[0].lead && views.iter().filter(|view| view.lead).count() == 1);
        assert_eq!(views[0].entry.shortcut.as_deref(), Some("cmd-2"), "the layout's entry is kept");
    }

    #[test]
    fn a_node_without_a_view_is_not_a_screen() {
        let config = WorkspaceConfig::default();
        let with_review = workflow(json!([
            node("planning", 0, true),
            { "id": "review", "title": "Review", "plugin": "autopilot.review", "agent": "autopilot.review/agent", "order": 4, "lead": false },
        ]));
        // Review has no view, so it is not a tab. The workflow editor still is.
        assert_eq!(ids(&project_views(&with_review, &config)), ["planning", "workflow"]);
    }

    #[test]
    fn main_branch_ci_and_review_are_not_editor_views_even_when_a_view_was_stored() {
        let mut config = WorkspaceConfig::default();
        config.plugins.push(installed_node("autopilot.ci-responder", "main", "Main branch CI"));
        config.plugins.push(installed_node("autopilot.review", "agent", "Review"));
        config.plugins.push(InstalledPlugin {
            enabled: true,
            manifest: PluginManifest {
                id: "autopilot.canvas".into(),
                contributes: vec![PluginContribution {
                    id: "view".into(),
                    kind: KIND_VIEW.into(),
                    title: "Canvas".into(),
                    ..PluginContribution::default()
                }],
                ..PluginManifest::default()
            },
            ..InstalledPlugin::default()
        });
        let saved = workflow(json!([
            node("planning", 0, true),
            node("engineering", 1, false),
            { "id": "canvas", "title": "Canvas", "plugin": "autopilot.canvas", "view": "autopilot.canvas/view", "agent": "autopilot.canvas/agent", "order": 2, "lead": false },
            { "id": "main", "title": "Main branch CI", "plugin": "autopilot.ci-responder", "view": "autopilot.ci-responder/main", "agent": "autopilot.ci-responder/main", "order": 3, "lead": false },
            { "id": "review", "title": "Review", "plugin": "autopilot.review", "view": "autopilot.review/agent", "agent": "autopilot.review/agent", "order": 4, "lead": false },
        ]));
        let views = project_views(&saved, &config);
        let titles: Vec<&str> = views.iter().map(|view| view.title.as_str()).collect();
        assert_eq!(titles, ["PLANNING", "ENGINEERING", "Canvas", "Workflow"]);
    }

    #[test]
    fn two_workflows_give_two_sets_of_sub_views() {
        let config = WorkspaceConfig::default();
        let lean = workflow(json!([node("engineering", 1, false), node("planning", 0, true)]));
        let design = workflow(json!([node("planning", 0, true), node("design", 1, false), node("canvas", 2, false)]));
        assert_eq!(ids(&project_views(&lean, &config)), ["planning", "engineering", "workflow"]);
        assert_eq!(ids(&project_views(&design, &config)), ["planning", "design", "autopilot.canvas/view", "workflow"]);
    }

    #[test]
    fn a_switched_off_plugin_hides_its_node_and_nothing_is_added() {
        let mut config = WorkspaceConfig::default();
        for plugin in &mut config.plugins {
            plugin.enabled = false;
        }
        let views = project_views(default_project_workflow(), &config);
        assert_eq!(ids(&views), ["autopilot.canvas/view", "workflow"], "a disabled lead is not replaced");
        let other = workflow(json!([node("design", 0, true)]));
        assert_eq!(ids(&project_views(&other, &config)), ["workflow"], "design is switched off, so its node is hidden");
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
            ["planning", "engineering", "design", "workflow"]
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
        assert_eq!(ids(&views), ["planning", "engineering", "workflow"]);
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
    fn the_toggle_does_not_add_a_view_the_workflow_left_out() {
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
        assert_eq!(ids(&shown), ["planning", "workflow"]);
        assert_eq!(selected, None);
        let (shown, selected) = toggle(views.clone(), Some(views[0].clone()));
        assert_eq!((ids(&shown), selected), (vec!["planning", "workflow"], Some(0)));
        assert_eq!(toggle(views, None).1, None);
        assert_eq!(intent_target(&lean, &config, "task.open").as_deref(), Some("planning"));
        assert_eq!(intent_target(&lean, &config, "workstream.open"), None);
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
