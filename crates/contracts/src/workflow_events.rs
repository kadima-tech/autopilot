//! Workflow events and node containers (`workflow-events.ts`).
//!
//! `node-containers.json` is the built-in containers, the same file the
//! TypeScript reads. A project's links name event types; this module routes
//! an event along those links and never names a plugin.

use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::chat::{ChatActivityMode, ChatOutputKind, ChatOutputSpec, ChatSession, ChatWorkspace, ToolGrantId};
use crate::project_workflow::{ProjectWorkflow, ProjectWorkflowNode};
use crate::prompt_parts::PromptPartId;

const CATALOG_JSON: &str = include_str!("../../../packages/contracts/src/node-containers.json");

/// Event types the platform itself emits. A plugin event with the same shape is delivered the same way.
pub const WORKFLOW_EVENT_TYPES: &[&str] = &[
    "ci.status_changed",
    "pr.opened",
    "work.state_changed",
    "work.reported",
    "ticket.ready",
    "design.requested",
    "design.approved",
    "direction.proposed",
];

const LEGACY_LINKS: &[(&str, &str)] = &[
    ("Engineering tickets", "ticket.ready"),
    ("Design tickets", "design.requested"),
    ("Product directions", "direction.proposed"),
    ("Approved designs", "design.approved"),
];

pub fn legacy_link_triggers_value() -> Value {
    json!({
        "Engineering tickets": "ticket.ready",
        "Design tickets": "design.requested",
        "Product directions": "direction.proposed",
        "Approved designs": "design.approved"
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogFile {
    containers: Vec<CatalogContainer>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogContainer {
    id: String,
    surface: Option<String>,
    capability: String,
    subscribes: Vec<String>,
    view: Option<String>,
    prompt: Vec<String>,
    tools: Vec<String>,
    workspace: String,
    #[serde(default)]
    lease_session: bool,
    activity: String,
    context_file: Option<ContextFile>,
    output: Option<OutputFile>,
}

#[derive(Debug, Clone, Deserialize)]
struct ContextFile {
    file: String,
    objective: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutputFile {
    file: String,
    max_bytes: usize,
}

fn catalog() -> &'static [CatalogContainer] {
    static CATALOG: OnceLock<Vec<CatalogContainer>> = OnceLock::new();
    CATALOG.get_or_init(|| serde_json::from_str::<CatalogFile>(CATALOG_JSON).expect("node-containers.json parses").containers).as_slice()
}

pub struct LeaseFields {
    pub prompt: Vec<PromptPartId>,
    pub tools: Vec<ToolGrantId>,
    pub workspace: ChatWorkspace,
    pub session: Option<ChatSession>,
    pub context_file: Option<(String, String)>,
    pub output: Option<ChatOutputSpec>,
    pub activity: ChatActivityMode,
    pub surface: String,
}

fn activity(value: &str) -> ChatActivityMode {
    match value {
        "full" => ChatActivityMode::Full,
        "progress-only" => ChatActivityMode::ProgressOnly,
        _ => ChatActivityMode::IntentOnly,
    }
}

/// The lease fields of the container addressed by a built-in surface or a container id.
pub fn lease_fields(surface: &str) -> Option<LeaseFields> {
    let container = catalog().iter().find(|container| container.surface.as_deref() == Some(surface) || container.id == surface)?;
    Some(LeaseFields {
        prompt: container.prompt.iter().map(|part| PromptPartId::from_wire(part).unwrap_or_else(|| panic!("unknown prompt part {part}"))).collect(),
        tools: container.tools.iter().map(|tool| ToolGrantId::from_wire(tool).unwrap_or_else(|| panic!("unknown tool {tool}"))).collect(),
        workspace: if container.workspace == "git-worktree" { ChatWorkspace::GitWorktree } else { ChatWorkspace::Scratch },
        session: container.lease_session.then_some(ChatSession::HarnessResume),
        context_file: container.context_file.clone().map(|file| (file.file, file.objective)),
        output: container.output.clone().map(|output| ChatOutputSpec {
            kind: ChatOutputKind::JsonFile,
            file: output.file,
            max_bytes: output.max_bytes,
        }),
        activity: activity(&container.activity),
        surface: container.surface.clone().unwrap_or_else(|| container.id.clone()),
    })
}

fn event_type(value: &str) -> bool {
    let mut parts = value.split('.');
    let head = parts.next().unwrap_or("");
    let tail = parts.next().is_some();
    !head.is_empty() && head.chars().next().is_some_and(|char| char.is_ascii_lowercase()) && head.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit()) && tail && value.split('.').skip(1).all(|part| !part.is_empty() && part.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_'))
}

pub fn link_trigger(trigger: Option<&str>, label: Option<&str>) -> Option<String> {
    if let Some(trigger) = trigger {
        if event_type(trigger) {
            return Some(trigger.to_string());
        }
    }
    let label = label.map(str::trim).filter(|label| !label.is_empty())?;
    LEGACY_LINKS.iter().find(|(known, _)| *known == label).map(|(_, event)| (*event).to_string())
}

fn node_agent<'a>(node: &'a ProjectWorkflowNode) -> Option<&'a str> {
    if let Some(agent) = node.agent.as_deref() {
        return Some(agent);
    }
    catalog().iter().find(|container| container.view.as_deref() == Some(node.view.as_str())).map(|container| container.id.as_str())
}

/// Where an event goes. See `routeWorkflowEvent` in the TypeScript module.
pub struct WorkflowDelivery<'a> {
    pub to_id: &'a str,
    pub agent: Option<String>,
    pub capability: Option<String>,
}

pub fn route_workflow_event<'a>(workflow: &'a ProjectWorkflow, event: &str, source_node_id: Option<&str>) -> Vec<WorkflowDelivery<'a>> {
    if !event_type(event) {
        return Vec::new();
    }
    let mut deliveries = Vec::new();
    let mut matched = false;
    for link in &workflow.links {
        if link_trigger(link.trigger.as_deref(), link.label.as_deref()).as_deref() != Some(event) {
            continue;
        }
        if source_node_id.is_some_and(|source| source != link.from) {
            continue;
        }
        matched = true;
        let Some(to) = workflow.nodes.iter().find(|node| node.id == link.to) else { continue };
        let agent = node_agent(to).map(str::to_string);
        let container = agent.as_deref().and_then(|id| catalog().iter().find(|container| container.id == id));
        if container.is_some_and(|container| !container.subscribes.iter().any(|subscribed| subscribed == event)) {
            continue;
        }
        deliveries.push(WorkflowDelivery {
            to_id: to.id.as_str(),
            capability: container.map(|container| container.capability.clone()),
            agent,
        });
    }
    if matched {
        return deliveries;
    }
    let Some(entry) = workflow.entry.as_deref().and_then(|id| workflow.nodes.iter().find(|node| node.id == id)).or_else(|| workflow.nodes.iter().find(|node| node.lead)) else {
        return deliveries;
    };
    let agent = node_agent(entry).map(str::to_string);
    let container = agent.as_deref().and_then(|id| catalog().iter().find(|container| container.id == id));
    vec![WorkflowDelivery { to_id: entry.id.as_str(), capability: container.map(|container| container.capability.clone()), agent }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_workflow::default_project_workflow;

    #[test]
    fn the_preset_routes_todays_flows() {
        let workflow = default_project_workflow();
        let to = |event, source| route_workflow_event(workflow, event, source).into_iter().map(|delivery| delivery.to_id.to_string()).collect::<Vec<_>>();
        assert_eq!(to("ticket.ready", Some("planning")), vec!["engineering"]);
        assert_eq!(to("design.approved", Some("design")), vec!["engineering"]);
        assert_eq!(to("design.requested", Some("engineering")), vec!["planning"]);
        assert_eq!(to("ci.status_changed", None), vec!["planning"]);
        let workstream = lease_fields("workstream").unwrap();
        assert!(workstream.tools.iter().any(|tool| tool.as_str() == "memory.propose"));
        assert_eq!(workstream.session, Some(crate::chat::ChatSession::HarnessResume));
    }
}
