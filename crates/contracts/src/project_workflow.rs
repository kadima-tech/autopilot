use std::sync::OnceLock;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::schema::{Issue, Schema};
use crate::workspace::{contribution_ref_schema, local_id, plugin_id};
use crate::{contract, view};

const DEFAULTS_JSON: &str = include_str!("../data/project-workflow.defaults.json");
const NEW_PROJECT_JSON: &str = include_str!("../data/project-workflow.new.json");

pub const PROJECT_WORKFLOW_KEY: &str = "workflow";
pub const PROJECT_WORKFLOW_MAX_NODES: usize = 32;
pub const PROJECT_WORKFLOW_MAX_LINKS: usize = 128;

fn event_type_schema() -> Schema {
    Schema::string()
        .trim()
        .regex("^[a-z][a-z0-9]*(\\.[a-z0-9_]+)+$", "", Some("A trigger is a dotted event type, such as design.requested"))
        .max(80usize)
}

fn node_config_value_schema() -> Schema {
    Schema::union(vec![Schema::boolean(), Schema::number(), Schema::string().max(400usize)])
}

/// The harness a plugin step runs its agent turns on; absent means the project worker default ([`node_harness_choice`]).
#[contract]
pub struct ProjectWorkflowNodeHarness {
    #[contract(trim, min = 1, max = 80)]
    pub adapter: String,
    #[contract(trim, min = 1, max = 160)]
    pub model: Option<String>,
    #[contract(trim, min = 1, max = 160)]
    pub profile_id: Option<String>,
}

/// One node the project opted into: a plugin container and the view it opens.
#[contract]
pub struct ProjectWorkflowNode {
    /// Unique within the workflow; links name nodes by it.
    #[contract(schema = local_id())]
    pub id: String,
    #[contract(trim, min = 1, max = 80)]
    pub title: String,
    /// The plugin that contributes this node's container.
    #[contract(schema = plugin_id())]
    pub plugin: String,
    /// The view it opens, as `<plugin>/<contribution>`; absent when the container has no screen of its own.
    #[contract(schema = contribution_ref_schema())]
    pub view: Option<String>,
    /// The node container. Absent on a document saved before containers existed.
    #[contract(schema = contribution_ref_schema())]
    pub agent: Option<String>,
    /// Its place among the Project view's sub-views, lowest first.
    #[contract(min = 0, max = 10000)]
    pub order: i64,
    /// The Project Lead, which is the entry point. At most one node has it.
    #[contract(default = false)]
    pub lead: bool,
    /// Option values by option id; a left-out option uses its default, an undeclared key is kept and ignored.
    #[contract(schema = Schema::record_keyed(local_id(), node_config_value_schema()))]
    pub config: Option<IndexMap<String, Value>>,
    /// The harness this step runs on, for a container that declares `harnessChoice`.
    pub harness: Option<ProjectWorkflowNodeHarness>,
    /// Fields this build does not know, kept as written.
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// An event flowing from one node the project listed to another.
#[contract]
pub struct ProjectWorkflowLink {
    #[contract(schema = local_id())]
    pub from: String,
    #[contract(schema = local_id())]
    pub to: String,
    /// What flows along it, such as "Design tickets". Kept for documents saved before triggers.
    #[contract(trim, min = 1, max = 120)]
    pub label: Option<String>,
    /// The event type the link carries, such as `design.requested`.
    #[contract(schema = event_type_schema())]
    pub trigger: Option<String>,
    /// The event the target sends back along this link, such as `work.reported` answering `ticket.ready`.
    #[contract(schema = event_type_schema())]
    pub response: Option<String>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

pub fn project_workflow_lead_error<'a>(nodes: impl IntoIterator<Item = (&'a str, bool)>) -> Option<String> {
    let leads: Vec<&str> = nodes.into_iter().filter(|(_, lead)| *lead).map(|(id, _)| id).collect();
    match leads.len() {
        0 | 1 => None,
        count => Some(format!(
            "A workflow can mark at most one Project Lead; {count} nodes are marked as the lead ({}).",
            leads.join(", ")
        )),
    }
}

fn check_workflow(value: &Value) -> Vec<Issue> {
    let nodes = value.get("nodes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let mut issues = Vec::new();
    let ids: Vec<&str> = nodes.iter().map(|node| node.get("id").and_then(Value::as_str).unwrap_or_default()).collect();
    let flagged = nodes.iter().map(|node| {
        (node.get("id").and_then(Value::as_str).unwrap_or_default(), node.get("lead") == Some(&Value::Bool(true)))
    });
    if let Some(message) = project_workflow_lead_error(flagged) {
        issues.push(Issue::custom(vec!["nodes".into()], message));
    }
    let leads: Vec<&str> = nodes
        .iter()
        .filter(|node| node.get("lead") == Some(&Value::Bool(true)))
        .filter_map(|node| node.get("id").and_then(Value::as_str))
        .collect();
    let entry = value.get("entry").and_then(Value::as_str);
    if leads.len() <= 1 {
        if let (Some(entry), [lead]) = (entry, leads.as_slice()) {
            if ids.contains(&entry) && entry != *lead {
                issues.push(Issue::custom(
                    vec!["entry".into()],
                    format!("The entry point and the Project Lead must be the same node (\"{entry}\" is the entry and \"{lead}\" is marked as the lead)."),
                ));
            }
        }
        if !ids.is_empty() && entry.is_none() && leads.is_empty() {
            issues.push(Issue::custom(
                vec!["entry".into()],
                "A workflow with nodes needs an entry point, the Project Lead.".to_string(),
            ));
        }
    }
    if let Some(entry) = entry {
        if !ids.contains(&entry) {
            issues.push(Issue::custom(
                vec!["entry".into()],
                format!("The entry point \"{entry}\" is not one of this workflow's nodes."),
            ));
        }
    }
    let links = value.get("links").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    for (index, link) in links.iter().enumerate() {
        let from = link.get("from").and_then(Value::as_str).unwrap_or_default();
        let to = link.get("to").and_then(Value::as_str).unwrap_or_default();
        if !ids.contains(&from) || !ids.contains(&to) {
            issues.push(Issue::custom(
                vec!["links".into(), index.into()],
                format!("The link from \"{from}\" to \"{to}\" names a node this workflow does not have."),
            ));
        }
    }
    issues
}

/// A project's workflow, as saved. An empty one is a project that has not chosen nodes.
#[contract(refine = check_workflow)]
pub struct ProjectWorkflow {
    #[contract(literal = 1)]
    pub version: i64,
    #[contract(trim, min = 1, max = 80)]
    pub name: String,
    #[contract(trim, max = 400, default)]
    pub description: String,
    /// The Project Lead: the node new work starts at. A `lead` flag names the same node.
    #[contract(schema = local_id())]
    pub entry: Option<String>,
    #[contract(max = 32)]
    pub nodes: Vec<ProjectWorkflowNode>,
    #[contract(max = 128, default)]
    pub links: Vec<ProjectWorkflowLink>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

impl ProjectWorkflow {
    pub fn lead(&self) -> Option<&ProjectWorkflowNode> {
        self.nodes.iter().find(|node| node.lead)
    }

    pub fn ordered_nodes(&self) -> Vec<&ProjectWorkflowNode> {
        let mut nodes: Vec<&ProjectWorkflowNode> = self.nodes.iter().collect();
        nodes.sort_by_key(|node| node.order);
        nodes
    }
}

pub fn default_project_workflow() -> &'static ProjectWorkflow {
    static DEFAULT: OnceLock<ProjectWorkflow> = OnceLock::new();
    DEFAULT.get_or_init(|| {
        let value: Value = serde_json::from_str(DEFAULTS_JSON).expect("project-workflow.defaults.json parses");
        crate::parse(&value).expect("the default project workflow is valid")
    })
}

/// The workflow stored with a new project: the default and a review agent. A project that stored none reads as the default.
pub fn new_project_workflow() -> &'static ProjectWorkflow {
    static NEW: OnceLock<ProjectWorkflow> = OnceLock::new();
    NEW.get_or_init(|| {
        let added: ProjectWorkflowAddition = serde_json::from_str(NEW_PROJECT_JSON).expect("project-workflow.new.json parses");
        let mut workflow = default_project_workflow().clone();
        workflow.description = added.description;
        workflow.nodes.extend(added.nodes);
        workflow.links.extend(added.links);
        workflow
    })
}

#[derive(serde::Deserialize)]
struct ProjectWorkflowAddition {
    description: String,
    nodes: Vec<ProjectWorkflowNode>,
    links: Vec<ProjectWorkflowLink>,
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

pub fn keep_project_workflow(previous: &Value, next: Map<String, Value>) -> Map<String, Value> {
    let previous = match previous {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    };
    let mut out = next;
    match previous.get(PROJECT_WORKFLOW_KEY) {
        Some(stored) => {
            out.insert(PROJECT_WORKFLOW_KEY.into(), stored.clone());
        }
        None => {
            out.shift_remove(PROJECT_WORKFLOW_KEY);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::PathSegment;

    #[test]
    fn a_saved_configuration_keeps_the_stored_workflow() {
        let next = |value: Value| value.as_object().cloned().unwrap();
        let kept = keep_project_workflow(&serde_json::json!({ "workflow": { "version": 2 } }), next(serde_json::json!({ "a": 1, "workflow": { "version": 9 } })));
        assert_eq!(Value::Object(kept), serde_json::json!({ "a": 1, "workflow": { "version": 2 } }));
        let dropped = keep_project_workflow(&Value::String("{}".into()), next(serde_json::json!({ "workflow": 1, "b": 2 })));
        assert_eq!(Value::Object(dropped), serde_json::json!({ "b": 2 }));
    }
    use serde_json::json;

    fn node(id: &str, order: i64, lead: bool) -> Value {
        json!({ "id": id, "title": id, "plugin": format!("autopilot.{id}"), "view": format!("autopilot.{id}/view"), "order": order, "lead": lead })
    }

    fn workflow(nodes: Vec<Value>) -> Value {
        json!({ "version": 1, "name": "Mine", "nodes": nodes })
    }

    #[test]
    fn the_preset_is_planning_leading_engineering_design_and_canvas() {
        let workflow = default_project_workflow();
        assert_eq!(workflow.lead().and_then(|node| node.view.as_deref()), Some("autopilot.planning/view"));
        let views: Vec<&str> = workflow.ordered_nodes().iter().filter_map(|node| node.view.as_deref()).collect();
        assert_eq!(
            views,
            ["autopilot.planning/view", "autopilot.engineering/view", "autopilot.design/view", "autopilot.canvas/view"]
        );
    }

    #[test]
    fn a_new_project_adds_a_review_agent_to_the_default() {
        let (new, default) = (new_project_workflow(), default_project_workflow());
        let agents = |workflow: &ProjectWorkflow| workflow.nodes.iter().filter_map(|node| node.agent.clone()).collect::<Vec<_>>();
        assert_eq!(agents(new), [agents(default), vec!["autopilot.review/agent".into()]].concat());
        assert_eq!(new.links[..default.links.len()], default.links[..]);
        let stored = json!({ "workflow": new });
        assert_eq!(&project_workflow(&stored).workflow, new, "it is valid and reads back as it was stored");
    }

    #[test]
    fn the_entry_and_the_project_lead_are_one_node() {
        let none = crate::parse::<ProjectWorkflow>(&workflow(vec![node("planning", 0, false)])).unwrap_err();
        assert_eq!(none.message(), "A workflow with nodes needs an entry point, the Project Lead.");
        assert!(crate::parse::<ProjectWorkflow>(&workflow(vec![])).is_ok());
        let by_lead = crate::parse::<ProjectWorkflow>(&workflow(vec![node("planning", 0, true)])).unwrap();
        assert_eq!(by_lead.lead().map(|node| node.id.as_str()), Some("planning"));
        let two = crate::parse::<ProjectWorkflow>(&workflow(vec![node("planning", 0, true), node("design", 1, true)]))
            .unwrap_err();
        assert_eq!(two.message(), "A workflow can mark at most one Project Lead; 2 nodes are marked as the lead (planning, design).");
        assert_eq!(two.issues[0].path, vec![PathSegment::from("nodes")]);
        let one = crate::parse::<ProjectWorkflow>(&workflow(vec![node("planning", 0, true), node("design", 1, false)])).unwrap();
        assert_eq!(one.lead().map(|node| node.id.as_str()), Some("planning"));
    }

    #[test]
    fn a_saved_workflow_is_read_and_anything_else_is_the_default() {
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

    #[test]
    fn a_node_with_no_view_is_a_step_without_a_screen() {
        let parsed: ProjectWorkflow = crate::parse(&json!({
            "version": 1, "name": "Mine",
            "nodes": [
                { "id": "planning", "title": "Planning", "plugin": "autopilot.planning", "view": "autopilot.planning/view", "agent": "autopilot.planning/pm", "order": 0, "lead": true },
                { "id": "review", "title": "Review", "plugin": "autopilot.review", "agent": "autopilot.review/agent", "order": 4, "lead": false }
            ]
        }))
        .unwrap();
        assert_eq!(parsed.nodes[1].view, None);
        assert_eq!(parsed.nodes[1].agent.as_deref(), Some("autopilot.review/agent"));
    }

    #[test]
    fn a_named_entry_must_be_the_lead_and_every_reference_a_node() {
        let with = |nodes: Vec<Value>, extra: Value| {
            let mut value = workflow(nodes);
            value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            crate::parse::<ProjectWorkflow>(&value)
        };
        let by_entry = with(vec![node("design", 0, false)], json!({ "entry": "design" })).unwrap();
        assert_eq!(crate::workflow_events::workflow_entry(&by_entry).map(|node| node.id.as_str()), Some("design"));
        assert!(with(vec![node("planning", 0, true)], json!({ "entry": "planning" })).is_ok());
        let disagree = with(vec![node("planning", 0, true), node("design", 1, false)], json!({ "entry": "design" })).unwrap_err();
        assert_eq!(
            disagree.message(),
            "The entry point and the Project Lead must be the same node (\"design\" is the entry and \"planning\" is marked as the lead)."
        );
        let dangling = with(vec![node("planning", 0, true)], json!({ "entry": "missing", "links": [{ "from": "planning", "to": "gone", "trigger": "design.requested" }] })).unwrap_err();
        assert_eq!(
            dangling.issues.iter().map(|issue| issue.message.as_str()).collect::<Vec<_>>(),
            [
                "The entry point \"missing\" is not one of this workflow's nodes.",
                "The link from \"planning\" to \"gone\" names a node this workflow does not have.",
            ]
        );
    }

    #[test]
    fn saving_a_configuration_keeps_the_stored_workflow_and_cannot_set_one() {
        let stored = workflow(vec![node("planning", 0, true)]);
        let keep = |previous: Value, next: Value| Value::Object(keep_project_workflow(&previous, next.as_object().cloned().unwrap()));
        assert_eq!(keep(json!({ "workflow": stored, "a": 1 }), json!({ "b": 2 })), json!({ "b": 2, "workflow": stored }));
        assert_eq!(keep(json!({ "workflow": stored }), json!({ "workflow": workflow(vec![]) })), json!({ "workflow": stored }));
        assert_eq!(keep(json!({}), json!({ "workflow": workflow(vec![]), "b": 2 })), json!({ "b": 2 }));
        assert_eq!(keep(Value::String(json!({ "workflow": stored }).to_string()), json!({ "b": 2 })), json!({ "b": 2, "workflow": stored }));
    }
}
