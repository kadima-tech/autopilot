//! A project's workflow (`project-workflow.ts`): the plugins (agent types) a
//! project uses, each with the view it contributes and its order in the
//! Project view, and the links showing how information flows between them.
//! Exactly one node is the Project Lead, the project's Planning view.
//!
//! It is stored with the project at `configuration.workflow`. A project that
//! never saved one has the default, read from
//! `packages/contracts/src/project-workflow.defaults.json`, the file the
//! TypeScript reads too.

use std::sync::OnceLock;

use serde_json::{Map, Value};

use crate::schema::Issue;
use crate::workspace::{contribution_ref_schema, local_id, plugin_id};
use crate::{contract, view};

const DEFAULTS_JSON: &str = include_str!("../../../packages/contracts/src/project-workflow.defaults.json");

/// Where a project's workflow is kept in its configuration.
pub const PROJECT_WORKFLOW_KEY: &str = "workflow";
pub const PROJECT_WORKFLOW_MAX_NODES: usize = 32;
pub const PROJECT_WORKFLOW_MAX_LINKS: usize = 128;

/// One plugin the project uses and the view it contributes to the Project view.
#[contract]
pub struct ProjectWorkflowNode {
    /// Unique within the workflow; links name nodes by it.
    #[contract(schema = local_id())]
    pub id: String,
    #[contract(trim, min = 1, max = 80)]
    pub title: String,
    /// The plugin (agent type) this node is, such as `autopilot.engineering`.
    #[contract(schema = plugin_id())]
    pub plugin: String,
    /// The view it provides, as `<plugin>/<contribution>`.
    #[contract(schema = contribution_ref_schema())]
    pub view: String,
    /// Its place among the Project view's sub-views, lowest first.
    #[contract(min = 0, max = 10000)]
    pub order: i64,
    /// The Project Lead: the project's Planning view. Exactly one node has it.
    #[contract(default = false)]
    pub lead: bool,
    /// Fields this build does not know, kept as written.
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// Information flowing from one node to another.
#[contract]
pub struct ProjectWorkflowLink {
    #[contract(schema = local_id())]
    pub from: String,
    #[contract(schema = local_id())]
    pub to: String,
    /// What flows along it, such as "Design tickets".
    #[contract(trim, min = 1, max = 120)]
    pub label: Option<String>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// The one rule a workflow is held to: exactly one Project Lead.
pub fn project_workflow_lead_error<'a>(nodes: impl IntoIterator<Item = (&'a str, bool)>) -> Option<String> {
    let leads: Vec<&str> = nodes.into_iter().filter(|(_, lead)| *lead).map(|(id, _)| id).collect();
    match leads.len() {
        1 => None,
        0 => Some("A workflow needs exactly one Project Lead; no node is marked as the lead.".into()),
        count => Some(format!(
            "A workflow needs exactly one Project Lead; {count} nodes are marked as the lead ({}).",
            leads.join(", ")
        )),
    }
}

fn one_lead(value: &Value) -> Vec<Issue> {
    let nodes = value.get("nodes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let nodes = nodes.iter().map(|node| {
        (node.get("id").and_then(Value::as_str).unwrap_or_default(), node.get("lead") == Some(&Value::Bool(true)))
    });
    project_workflow_lead_error(nodes).map(|message| vec![Issue::custom(vec!["nodes".into()], message)]).unwrap_or_default()
}

/// A project's workflow, as saved or as the default.
#[contract(refine = one_lead)]
pub struct ProjectWorkflow {
    #[contract(literal = 1)]
    pub version: i64,
    #[contract(trim, min = 1, max = 80)]
    pub name: String,
    #[contract(trim, max = 400, default)]
    pub description: String,
    #[contract(max = 32)]
    pub nodes: Vec<ProjectWorkflowNode>,
    #[contract(max = 128, default)]
    pub links: Vec<ProjectWorkflowLink>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

impl ProjectWorkflow {
    /// The Project Lead node. A parsed workflow always has exactly one.
    pub fn lead(&self) -> Option<&ProjectWorkflowNode> {
        self.nodes.iter().find(|node| node.lead)
    }

    /// The nodes in navigation order (by `order`, then as listed).
    pub fn ordered_nodes(&self) -> Vec<&ProjectWorkflowNode> {
        let mut nodes: Vec<&ProjectWorkflowNode> = self.nodes.iter().collect();
        nodes.sort_by_key(|node| node.order);
        nodes
    }
}

/// The workflow of a project that never saved one: today's views, Planning leading.
pub fn default_project_workflow() -> &'static ProjectWorkflow {
    static DEFAULT: OnceLock<ProjectWorkflow> = OnceLock::new();
    DEFAULT.get_or_init(|| {
        let value: Value = serde_json::from_str(DEFAULTS_JSON).expect("project-workflow.defaults.json parses");
        crate::parse(&value).expect("the default project workflow is valid")
    })
}

/// Whether a project's workflow is one it saved or the default it falls back to.
#[contract]
pub enum ProjectWorkflowSource {
    Saved,
    Default,
}

/// `GET /api/projects/:id/workflow`.
#[view]
pub struct ProjectWorkflowView {
    pub workflow: ProjectWorkflow,
    pub source: ProjectWorkflowSource,
}

/// The workflow a project's configuration holds, or the default when it
/// holds none (or one this build cannot read, which the API never writes).
pub fn project_workflow(configuration: &Value) -> ProjectWorkflowView {
    let configuration = match configuration {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    };
    match configuration.get(PROJECT_WORKFLOW_KEY).map(crate::parse::<ProjectWorkflow>) {
        Some(Ok(workflow)) => ProjectWorkflowView { workflow, source: ProjectWorkflowSource::Saved },
        _ => ProjectWorkflowView { workflow: default_project_workflow().clone(), source: ProjectWorkflowSource::Default },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::PathSegment;
    use serde_json::json;

    fn node(id: &str, order: i64, lead: bool) -> Value {
        json!({ "id": id, "title": id, "plugin": format!("autopilot.{id}"), "view": format!("autopilot.{id}/view"), "order": order, "lead": lead })
    }

    fn workflow(nodes: Vec<Value>) -> Value {
        json!({ "version": 1, "name": "Mine", "nodes": nodes })
    }

    #[test]
    fn the_default_is_planning_leading_engineering_design_and_canvas() {
        let workflow = default_project_workflow();
        assert_eq!(workflow.lead().map(|node| node.view.as_str()), Some("autopilot.planning/view"));
        let views: Vec<&str> = workflow.ordered_nodes().iter().map(|node| node.view.as_str()).collect();
        assert_eq!(
            views,
            ["autopilot.planning/view", "autopilot.engineering/view", "autopilot.design/view", "autopilot.canvas/view"]
        );
    }

    #[test]
    fn exactly_one_lead_is_required() {
        let none = crate::parse::<ProjectWorkflow>(&workflow(vec![node("planning", 0, false)])).unwrap_err();
        assert_eq!(none.message(), "A workflow needs exactly one Project Lead; no node is marked as the lead.");
        assert_eq!(none.issues[0].path, vec![PathSegment::from("nodes")]);
        let two = crate::parse::<ProjectWorkflow>(&workflow(vec![node("planning", 0, true), node("design", 1, true)]))
            .unwrap_err();
        assert_eq!(two.message(), "A workflow needs exactly one Project Lead; 2 nodes are marked as the lead (planning, design).");
        let empty = crate::parse::<ProjectWorkflow>(&workflow(vec![])).unwrap_err();
        assert!(empty.message().contains("no node is marked"));
        let one = crate::parse::<ProjectWorkflow>(&workflow(vec![node("planning", 0, true), node("design", 1, false)])).unwrap();
        assert_eq!(one.lead().map(|node| node.id.as_str()), Some("planning"));
    }

    #[test]
    fn a_saved_workflow_is_read_and_anything_else_falls_back_to_the_default() {
        let saved = workflow(vec![node("planning", 0, true), node("engineering", 1, false)]);
        let view = project_workflow(&json!({ "workflow": saved, "planning": {} }));
        assert_eq!(view.source, ProjectWorkflowSource::Saved);
        assert_eq!(view.workflow.nodes.len(), 2);
        for configuration in [json!({}), Value::Null, json!({ "workflow": { "version": 2 } }), json!("not json")] {
            let view = project_workflow(&configuration);
            assert_eq!(view.source, ProjectWorkflowSource::Default);
            assert_eq!(&view.workflow, default_project_workflow());
        }
        let text = project_workflow(&Value::String(json!({ "workflow": saved }).to_string()));
        assert_eq!(text.source, ProjectWorkflowSource::Saved, "a configuration stored as text is read too");
    }

    #[test]
    fn unknown_fields_are_kept_for_a_later_editor() {
        let mut saved = workflow(vec![node("planning", 0, true)]);
        saved["nodes"][0]["position"] = json!({ "x": 10, "y": 20 });
        saved["origin"] = json!("community");
        let parsed: ProjectWorkflow = crate::parse(&saved).unwrap();
        let back = serde_json::to_value(&parsed).unwrap();
        assert_eq!(back["nodes"][0]["position"], json!({ "x": 10, "y": 20 }));
        assert_eq!(back["origin"], json!("community"));
    }
}
