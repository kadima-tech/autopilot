//! Workflow events and node containers (`workflow-events.ts`).
//!
//! `node-containers.json` is the built-in containers, the same file the
//! TypeScript reads. A project's links name event types; this module routes
//! an event along those links and never names a plugin.

use std::sync::{Mutex, OnceLock};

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
    plugin: String,
    title: String,
    surface: Option<String>,
    capability: String,
    subscribes: Vec<String>,
    #[serde(default)]
    emits: Vec<String>,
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

/// A built-in node container, the fields a project needs to place one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinContainer {
    pub id: String,
    pub plugin: String,
    pub title: String,
    pub view: Option<String>,
    pub capability: String,
    pub emits: Vec<String>,
    pub subscribes: Vec<String>,
}

/// The containers in `node-containers.json`. Listing one does not add it to a project.
pub fn builtin_node_containers() -> &'static [BuiltinContainer] {
    static LIST: OnceLock<Vec<BuiltinContainer>> = OnceLock::new();
    LIST.get_or_init(|| {
        catalog()
            .iter()
            .map(|container| BuiltinContainer {
                id: container.id.clone(),
                plugin: container.plugin.clone(),
                title: container.title.clone(),
                view: container.view.clone(),
                capability: container.capability.clone(),
                emits: container.emits.clone(),
                subscribes: container.subscribes.clone(),
            })
            .collect()
    })
    .as_slice()
}

fn catalog() -> &'static [CatalogContainer] {
    static CATALOG: OnceLock<Vec<CatalogContainer>> = OnceLock::new();
    CATALOG.get_or_init(|| serde_json::from_str::<CatalogFile>(CATALOG_JSON).expect("node-containers.json parses").containers).as_slice()
}

static EXTRA: Mutex<Vec<CatalogContainer>> = Mutex::new(Vec::new());

fn extra_containers() -> Vec<CatalogContainer> {
    EXTRA.lock().unwrap_or_else(|poison| poison.into_inner()).clone()
}

fn container_by_id(id: &str) -> Option<CatalogContainer> {
    catalog().iter().find(|container| container.id == id).cloned().or_else(|| extra_containers().into_iter().find(|container| container.id == id))
}

fn container_for_surface(surface: &str) -> Option<CatalogContainer> {
    catalog()
        .iter()
        .find(|container| container.surface.as_deref() == Some(surface) || container.id == surface)
        .cloned()
        .or_else(|| extra_containers().into_iter().find(|container| container.surface.as_deref() == Some(surface) || container.id == surface))
}

/// Replace the plugin containers a lease can address. Built-in ids are ignored.
/// Each pair is a plugin id and one contribution object, the same JSON
/// `containerFromContribution` reads.
pub fn set_node_containers(contributions: Vec<(String, Value)>) {
    let mut containers = Vec::new();
    for (plugin_id, contribution) in contributions {
        let Some(container) = container_from_contribution(&plugin_id, &contribution) else { continue };
        if catalog().iter().any(|builtin| builtin.id == container.id) || containers.iter().any(|existing: &CatalogContainer| existing.id == container.id) {
            continue;
        }
        containers.push(container);
    }
    *EXTRA.lock().unwrap_or_else(|poison| poison.into_inner()) = containers;
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// A `kind: "node"` contribution as a container. Unknown prompt parts and tools
/// are dropped: a plugin cannot make the catalog panic.
fn container_from_contribution(plugin_id: &str, contribution: &Value) -> Option<CatalogContainer> {
    if contribution.get("kind").and_then(Value::as_str) != Some("node") {
        return None;
    }
    let id = contribution.get("id").and_then(Value::as_str)?;
    let capability = contribution.get("capability").and_then(Value::as_str).unwrap_or("");
    if !capability_name(capability) {
        return None;
    }
    let workspace = if contribution.get("workspace").and_then(Value::as_str) == Some("git-worktree") { "git-worktree" } else { "scratch" };
    let activity = match contribution.get("activity").and_then(Value::as_str) {
        Some("full") => "full",
        Some("progress-only") => "progress-only",
        _ => "intent-only",
    };
    let context_file = contribution.get("contextFile").and_then(|file| {
        Some(ContextFile { file: file.get("file")?.as_str()?.to_string(), objective: file.get("objective")?.as_str()?.to_string() })
    });
    let output = contribution.get("output").and_then(|output| {
        Some(OutputFile {
            file: output.get("file")?.as_str()?.to_string(),
            max_bytes: output.get("maxBytes").and_then(Value::as_u64)? as usize,
        })
    });
    Some(CatalogContainer {
        id: format!("{plugin_id}/{id}"),
        plugin: plugin_id.to_string(),
        title: contribution.get("title").and_then(Value::as_str).unwrap_or(id).to_string(),
        surface: contribution.get("surface").and_then(Value::as_str).map(str::to_string),
        capability: capability.to_string(),
        subscribes: string_list(contribution.get("subscribes")).into_iter().filter(|event| event_type(event)).collect(),
        emits: string_list(contribution.get("emits")).into_iter().filter(|event| event_type(event)).collect(),
        view: contribution.get("view").and_then(Value::as_str).map(str::to_string),
        prompt: string_list(contribution.get("prompt")),
        tools: string_list(contribution.get("tools")),
        workspace: workspace.to_string(),
        lease_session: contribution.get("leaseSession").and_then(Value::as_bool).unwrap_or(false),
        activity: activity.to_string(),
        context_file,
        output,
    })
}

fn capability_name(value: &str) -> bool {
    let mut parts = value.split('.');
    let head = parts.next().unwrap_or("");
    !head.is_empty()
        && head.chars().next().is_some_and(|char| char.is_ascii_lowercase())
        && head.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit())
        && parts.all(|part| !part.is_empty() && part.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_'))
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
    let container = container_for_surface(surface)?;
    let builtin = catalog().iter().any(|known| known.id == container.id);
    let part = |name: &str| {
        PromptPartId::from_wire(name).or_else(|| {
            if builtin {
                panic!("unknown prompt part {name}");
            }
            None
        })
    };
    let tool = |name: &str| {
        ToolGrantId::from_wire(name).or_else(|| {
            if builtin {
                panic!("unknown tool {name}");
            }
            None
        })
    };
    Some(LeaseFields {
        prompt: container.prompt.iter().filter_map(|name| part(name)).collect(),
        tools: container.tools.iter().filter_map(|name| tool(name)).collect(),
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

/// A dotted event name, such as `design.requested`.
pub fn is_workflow_event(value: &str) -> bool {
    event_type(value)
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

fn node_agent(node: &ProjectWorkflowNode) -> Option<&str> {
    if let Some(agent) = node.agent.as_deref() {
        return Some(agent);
    }
    let view = node.view.as_deref()?;
    catalog().iter().find(|container| container.view.as_deref() == Some(view)).map(|container| container.id.as_str())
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
        let container = agent.as_deref().and_then(container_by_id);
        if container.as_ref().is_some_and(|container| !container.subscribes.iter().any(|subscribed| subscribed == event)) {
            continue;
        }
        deliveries.push(WorkflowDelivery {
            to_id: to.id.as_str(),
            capability: container.map(|container| container.capability),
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
    let container = agent.as_deref().and_then(container_by_id);
    vec![WorkflowDelivery { to_id: entry.id.as_str(), capability: container.map(|container| container.capability), agent }]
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

    #[test]
    fn a_plugin_container_is_leased_without_panicking() {
        assert!(lease_fields("example.plugin/agent").is_none());
        set_node_containers(vec![(
            "example.plugin".into(),
            json!({
                "id": "agent",
                "kind": "node",
                "title": "Example",
                "capability": "example",
                "prompt": ["role.review", "not-a-part"],
                "tools": ["not-a-tool"],
                "workspace": "scratch",
                "leaseSession": true,
                "activity": "intent-only",
                "output": { "kind": "json-file", "file": "verdict.json", "maxBytes": 65536 }
            }),
        )]);
        let fields = lease_fields("example.plugin/agent").expect("the plugin container is registered");
        assert_eq!(fields.surface, "example.plugin/agent");
        assert_eq!(fields.prompt, vec![crate::prompt_parts::PromptPartId::RoleReview]);
        assert!(fields.tools.is_empty(), "an unknown tool is dropped");
        assert_eq!(fields.session, Some(crate::chat::ChatSession::HarnessResume));
        assert_eq!(fields.output.unwrap().file, "verdict.json");
        assert!(crate::worker_protocol::lease_chat_for("example.plugin/agent", &crate::worker_protocol::LeaseChatOptions::default()).is_some());
        set_node_containers(Vec::new());
    }
}
