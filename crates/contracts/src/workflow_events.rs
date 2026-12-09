//! Workflow events and node containers (`workflow-events.ts`).
//!
//! `node-containers.json` is the built-in containers, the same file the
//! TypeScript reads. A project's links name event types; this module routes
//! an event along those links and never names a plugin.

use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::chat::{ChatActivityMode, ChatOutputKind, ChatOutputSpec, ChatSession, ChatSpec, ChatSurface, ChatWorkspace, ToolGrantId};
use crate::project_workflow::{ProjectWorkflow, ProjectWorkflowNode};
use crate::prompt_parts::PromptPartId;

const CATALOG_JSON: &str = include_str!("../data/node-containers.json");

/// Event types the platform itself emits. A plugin event with the same shape is delivered the same way.
pub const WORKFLOW_EVENT_TYPES: &[&str] = &[
    "ci.status_changed",
    "ci.failed",
    "pr.opened",
    "pr.updated",
    "pr.merged",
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
    #[serde(default)]
    options: Value,
    #[serde(default)]
    harness_choice: bool,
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
    /// The actions (event types) it accepts as input. A link into it must carry one.
    pub subscribes: Vec<String>,
    /// Settings a project can change on this node.
    pub options: Vec<NodeOption>,
    /// It runs agent turns on a harness chosen per node (`node.harness`).
    pub harness_choice: bool,
}

/// How a node option is edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeOptionKind {
    Toggle,
    Number,
    Choice,
}

/// One value of a choice option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeChoice {
    pub value: String,
    pub title: String,
}

/// One setting a node container declares (`NodeOption` in the TypeScript).
/// The value is stored on the workflow node (`config`).
#[derive(Debug, Clone, PartialEq)]
pub struct NodeOption {
    pub id: String,
    pub title: String,
    pub kind: NodeOptionKind,
    pub help: Option<String>,
    pub default: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub choices: Vec<NodeChoice>,
}

impl Eq for NodeOption {}

const MAX_OPTIONS: usize = 16;

fn option_id(value: &str) -> bool {
    !value.is_empty()
        && value.split(['.', '-']).all(|part| !part.is_empty() && part.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit()))
}

fn trimmed(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.chars().take(max).collect())
}

fn node_option(raw: &Value) -> Option<NodeOption> {
    let id = raw.get("id")?.as_str().filter(|id| option_id(id))?.to_string();
    let title = trimmed(raw.get("title"), 80).unwrap_or_else(|| id.clone());
    let help = trimmed(raw.get("help"), 240);
    let finite = |key: &str| raw.get(key).and_then(Value::as_f64).filter(|value| value.is_finite());
    let base = |kind, default| NodeOption { id: id.clone(), title: title.clone(), kind, help: help.clone(), default, min: None, max: None, choices: Vec::new() };
    match raw.get("kind").and_then(Value::as_str)? {
        "toggle" => Some(base(NodeOptionKind::Toggle, Value::Bool(raw.get("default") == Some(&Value::Bool(true))))),
        "number" => {
            let (min, max) = (finite("min"), finite("max"));
            if let (Some(min), Some(max)) = (min, max) {
                if min > max {
                    return None;
                }
            }
            let value = finite("default").unwrap_or(min.unwrap_or(0.));
            let clamped = value.max(min.unwrap_or(value)).min(max.unwrap_or(value));
            let default = raw.get("default").filter(|stored| stored.as_f64() == Some(clamped)).cloned().unwrap_or_else(|| crate::js::number_value(clamped));
            Some(NodeOption { min, max, ..base(NodeOptionKind::Number, default) })
        }
        "choice" => {
            let choices: Vec<NodeChoice> = raw
                .get("choices")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|choice| match choice {
                    Value::String(value) => Some(NodeChoice { value: value.clone(), title: value.clone() }),
                    Value::Object(_) => {
                        let value = choice.get("value")?.as_str()?.to_string();
                        let title = trimmed(choice.get("title"), usize::MAX).unwrap_or_else(|| value.clone());
                        Some(NodeChoice { value, title })
                    }
                    _ => None,
                })
                .filter(|choice| !choice.value.is_empty() && choice.value.encode_utf16().count() <= 400)
                .collect();
            let preferred = choices.iter().find(|choice| raw.get("default").and_then(Value::as_str) == Some(choice.value.as_str())).or(choices.first())?;
            let default = Value::String(preferred.value.clone());
            Some(NodeOption { choices, ..base(NodeOptionKind::Choice, default) })
        }
        _ => None,
    }
}


/// The options a container or contribution declares. Malformed entries and repeated ids are dropped.
pub fn node_options(value: &Value) -> Vec<NodeOption> {
    let mut options: Vec<NodeOption> = Vec::new();
    for raw in value.as_array().map(Vec::as_slice).unwrap_or_default() {
        if let Some(option) = node_option(raw) {
            if options.len() < MAX_OPTIONS && !options.iter().any(|existing| existing.id == option.id) {
                options.push(option);
            }
        }
    }
    options
}

/// A stored value when it fits the option, otherwise the option's default.
pub fn node_option_value(option: &NodeOption, stored: Option<&Value>) -> Value {
    let fits = match (option.kind, stored) {
        (NodeOptionKind::Toggle, Some(Value::Bool(_))) => true,
        (NodeOptionKind::Number, Some(Value::Number(number))) => number.as_f64().is_some_and(|value| {
            value.is_finite() && option.min.is_none_or(|min| value >= min) && option.max.is_none_or(|max| value <= max)
        }),
        (NodeOptionKind::Choice, Some(Value::String(value))) => option.choices.iter().any(|choice| &choice.value == value),
        _ => false,
    };
    match stored {
        Some(value) if fits => value.clone(),
        _ => option.default.clone(),
    }
}

/// Every option `options` declares, with the node's value or the default.
pub fn node_config(node: &ProjectWorkflowNode, options: &[NodeOption]) -> indexmap::IndexMap<String, Value> {
    options
        .iter()
        .map(|option| (option.id.clone(), node_option_value(option, node.config.as_ref().and_then(|config| config.get(&option.id)))))
        .collect()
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
                options: node_options(&container.options),
                harness_choice: container.harness_choice,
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

/// What a chat surface is, from its built-in container (`chatSpecFromContainer`, as `CHAT_SPECS`).
pub fn chat_spec(surface: ChatSurface) -> &'static ChatSpec {
    static SPECS: OnceLock<Vec<ChatSpec>> = OnceLock::new();
    let specs = SPECS.get_or_init(|| {
        let file: Value = serde_json::from_str(CATALOG_JSON).expect("node-containers.json parses");
        let containers = file["containers"].as_array().map(Vec::as_slice).unwrap_or_default();
        containers
            .iter()
            .filter(|container| container["surface"].is_string())
            .map(|container| {
                let spec: serde_json::Map<String, Value> = ["surface", "harness", "tools", "prompt", "widgets", "composer", "workspace", "session", "output", "activity"]
                    .into_iter()
                    .filter_map(|key| container.get(key).map(|value| (key.to_string(), value.clone())))
                    .collect();
                serde_json::from_value(Value::Object(spec)).expect("a built-in container is a chat spec")
            })
            .collect()
    });
    specs.iter().find(|spec| spec.surface == surface).expect("every chat surface has a built-in container")
}

/// The capability of the container `agent` names (`autopilot.discovery/agent`
/// is `discovery`), built in or put in effect by a plugin.
pub fn container_capability(agent: &str) -> Option<String> {
    container_by_id(agent).map(|container| container.capability)
}

/// The chat surface of the container `agent` names, when it has one (`design`, `canvas`, …).
pub fn container_surface(agent: &str) -> Option<String> {
    container_by_id(agent).and_then(|container| container.surface)
}

/// The capabilities of the containers a workflow's nodes name, once each.
pub fn workflow_capabilities(workflow: &ProjectWorkflow) -> Vec<String> {
    let mut capabilities: Vec<String> = Vec::new();
    for capability in workflow.nodes.iter().filter_map(|node| node_agent(node).and_then(container_capability)) {
        if !capabilities.contains(&capability) {
            capabilities.push(capability);
        }
    }
    capabilities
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
        options: contribution.get("options").cloned().unwrap_or(Value::Null),
        harness_choice: contribution.get("harnessChoice").and_then(Value::as_bool).unwrap_or(false),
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

/// Whether the container a node names emits `event` (`nodeContainer(node)?.emits.includes(event)`).
pub fn node_emits(node: &ProjectWorkflowNode, event: &str) -> bool {
    node_agent(node).and_then(container_by_id).is_some_and(|container| container.emits.iter().any(|emitted| emitted == event))
}

/// Where an event goes. See `routeWorkflowEvent` in the TypeScript module.
pub struct WorkflowDelivery<'a> {
    /// The node it was sent from: the link's other end, or none at the entry.
    pub from: Option<&'a ProjectWorkflowNode>,
    pub to: &'a ProjectWorkflowNode,
    pub to_id: &'a str,
    pub agent: Option<String>,
    pub capability: Option<String>,
    /// The target node's option values, defaults filled in.
    pub config: indexmap::IndexMap<String, Value>,
    /// Whether the event answers the link it travels back along (`response`).
    pub response: bool,
}

fn delivery_to<'a>(from: Option<&'a ProjectWorkflowNode>, node: &'a ProjectWorkflowNode, response: bool) -> (WorkflowDelivery<'a>, Option<CatalogContainer>) {
    let agent = node_agent(node).map(str::to_string);
    let container = agent.as_deref().and_then(container_by_id);
    let options = container.as_ref().map(|container| node_options(&container.options)).unwrap_or_default();
    let delivery = WorkflowDelivery {
        from,
        to: node,
        to_id: node.id.as_str(),
        capability: container.as_ref().map(|container| container.capability.clone()),
        agent,
        config: node_config(node, &options),
        response,
    };
    (delivery, container)
}

pub fn route_workflow_event<'a>(workflow: &'a ProjectWorkflow, event: &str, source_node_id: Option<&str>) -> Vec<WorkflowDelivery<'a>> {
    if !event_type(event) {
        return Vec::new();
    }
    let mut deliveries = Vec::new();
    let mut matched = false;
    for link in &workflow.links {
        let forward = link_trigger(link.trigger.as_deref(), link.label.as_deref()).as_deref() == Some(event)
            && source_node_id.is_none_or(|source| source == link.from);
        let back = link.response.as_deref() == Some(event) && source_node_id.is_none_or(|source| source == link.to);
        for (target, source, response) in [(forward.then_some(&link.to), &link.from, false), (back.then_some(&link.from), &link.to, true)] {
            let Some(target) = target else { continue };
            matched = true;
            let Some(to) = workflow.nodes.iter().find(|node| &node.id == target) else { continue };
            let from = workflow.nodes.iter().find(|node| &node.id == source);
            let (delivery, container) = delivery_to(from, to, response);
            if container.as_ref().is_some_and(|container| !container.subscribes.iter().any(|subscribed| subscribed == event)) {
                continue;
            }
            deliveries.push(delivery);
        }
    }
    if matched {
        return deliveries;
    }
    let Some(entry) = workflow_entry(workflow) else {
        return deliveries;
    };
    vec![delivery_to(None, entry, false).0]
}

/// The entry node (`workflowEntry`): the one `entry` names, else the Project Lead.
pub fn workflow_entry(workflow: &ProjectWorkflow) -> Option<&ProjectWorkflowNode> {
    match workflow.entry.as_deref() {
        Some(id) => workflow.nodes.iter().find(|node| node.id == id),
        None => workflow.nodes.iter().find(|node| node.lead),
    }
}

/// The container a node names: its `agent`, else the built-in container of its view (`nodeAgentRef`).
pub fn node_agent_ref(node: &ProjectWorkflowNode) -> Option<&str> {
    node_agent(node)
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
        assert_eq!(to("work.reported", Some("engineering")), vec!["planning"], "a response goes back along its link");
        assert_eq!(to("work.reported", None), vec!["planning"]);
        assert!(route_workflow_event(workflow, "work.reported", Some("engineering"))[0].response);
        assert_eq!(to("ci.status_changed", None), vec!["planning"]);
        let workstream = lease_fields("workstream").unwrap();
        assert!(workstream.tools.iter().any(|tool| tool.as_str() == "memory.propose"));
        assert_eq!(workstream.session, Some(crate::chat::ChatSession::HarnessResume));
    }

    #[test]
    fn every_chat_surface_has_its_containers_spec() {
        for surface in ChatSurface::WIRE {
            let surface = ChatSurface::from_wire(surface).unwrap();
            assert_eq!(chat_spec(surface).surface, surface);
        }
        let design = chat_spec(ChatSurface::Design);
        assert!(design.composer.harness_picker && !design.composer.queue_while_running);
        assert_eq!(design.output.as_ref().map(|output| output.file.as_str()), Some("design-artifact.json"));
        assert!(!chat_spec(ChatSurface::Workstream).harness.allow_per_turn_override);
    }

    #[test]
    fn a_node_reads_its_options_from_its_container_with_defaults_filled_in() {
        let design = builtin_node_containers().iter().find(|container| container.capability == "design").unwrap();
        assert_eq!(design.options.len(), 1);
        assert_eq!(design.options[0].id, "directions");
        assert_eq!(design.options[0].default, json!(4));
        let mut workflow = default_project_workflow().clone();
        let node = workflow.nodes.iter_mut().find(|node| node.id == "design").unwrap();
        node.config = Some([("directions".to_string(), json!(2)), ("gone".to_string(), json!(true))].into_iter().collect());
        let delivered = route_workflow_event(&workflow, "design.requested", Some("planning"));
        assert_eq!(delivered[0].config.get("directions"), Some(&json!(2)));
        assert_eq!(delivered[0].config.len(), 1);
        let options = node_options(&json!([
            { "id": "mode", "kind": "choice", "title": "Mode", "choices": ["fast", { "value": "careful", "title": "Careful" }], "default": "careful" },
            { "id": "mode", "kind": "toggle" },
            { "id": "strict", "kind": "toggle", "title": "Strict", "default": true },
            { "id": "Bad id", "kind": "toggle" },
            { "id": "empty", "kind": "choice", "choices": [] },
            { "id": "range", "kind": "number", "min": 5, "max": 1 }
        ]));
        let ids: Vec<(&str, &Value)> = options.iter().map(|option| (option.id.as_str(), &option.default)).collect();
        assert_eq!(ids, vec![("mode", &json!("careful")), ("strict", &json!(true))]);
        assert_eq!(node_option_value(&design.options[0], Some(&json!(40))), json!(4));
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
        assert_eq!(container_capability("example.plugin/agent").as_deref(), Some("example"));
        assert_eq!(container_capability("autopilot.engineering/agent").as_deref(), Some("engineering"));
        assert_eq!(container_capability("gone.plugin/agent"), None);
        let mut workflow = default_project_workflow().clone();
        let mut node = workflow.nodes.iter().find(|node| node.id == "engineering").unwrap().clone();
        node.id = "example".into();
        node.agent = Some("example.plugin/agent".into());
        node.view = None;
        workflow.nodes.push(node);
        let capabilities = workflow_capabilities(&workflow);
        assert!(capabilities.contains(&"example".to_string()) && capabilities.contains(&"engineering".to_string()));
        assert_eq!(capabilities.iter().filter(|capability| *capability == "engineering").count(), 1);
        assert_eq!(fields.surface, "example.plugin/agent");
        assert_eq!(fields.prompt, vec![crate::prompt_parts::PromptPartId::RoleReview]);
        assert!(fields.tools.is_empty(), "an unknown tool is dropped");
        assert_eq!(fields.session, Some(crate::chat::ChatSession::HarnessResume));
        assert_eq!(fields.output.unwrap().file, "verdict.json");
        assert!(crate::worker_protocol::lease_chat_for("example.plugin/agent", &crate::worker_protocol::LeaseChatOptions::default()).is_some());
        let chat = crate::worker_protocol::lease_chat_for("example.plugin/agent", &crate::worker_protocol::LeaseChatOptions::default()).unwrap();
        let prompt = crate::prompt_parts::compose_prompt(&chat.prompt_parts, &crate::prompt_parts::PromptContext::default());
        assert_eq!(prompt.system, crate::prompt_parts::review_rules());

        // Two plugins may offer one capability; the link decides which node gets the event.
        let review = |title: &str| json!({ "id": "agent", "kind": "node", "title": title, "capability": "review", "subscribes": ["design.approved"] });
        set_node_containers(vec![("acme.review".into(), review("Review")), ("other.review".into(), review("Other review"))]);
        let mut workflow = default_project_workflow().clone();
        let mut node = workflow.nodes.iter().find(|node| node.id == "engineering").unwrap().clone();
        node.id = "review".into();
        node.lead = false;
        node.agent = Some("acme.review/agent".into());
        node.view = None;
        workflow.nodes.push(node);
        workflow.links = vec![crate::parse(&json!({ "from": "design", "to": "review", "trigger": "design.approved" })).unwrap()];
        let deliveries = route_workflow_event(&workflow, "design.approved", Some("design"));
        assert_eq!(deliveries.iter().map(|delivery| delivery.agent.as_deref()).collect::<Vec<_>>(), vec![Some("acme.review/agent")]);
        assert_eq!(deliveries[0].capability.as_deref(), Some("review"));
        set_node_containers(Vec::new());
    }

    fn workflow_with_links(links: Value) -> ProjectWorkflow {
        let mut value = serde_json::to_value(default_project_workflow()).unwrap();
        value["links"] = links;
        crate::parse(&value).unwrap()
    }

    fn targets(workflow: &ProjectWorkflow, event: &str, source: Option<&str>) -> Vec<String> {
        route_workflow_event(workflow, event, source).into_iter().map(|delivery| delivery.to_id.to_string()).collect()
    }

    #[test]
    fn the_preset_sends_design_requests_and_directions_along_their_links() {
        let workflow = default_project_workflow();
        assert_eq!(workflow_entry(workflow).map(|node| node.id.as_str()), Some("planning"));
        assert_eq!(targets(workflow, "design.requested", Some("planning")), vec!["design"]);
        assert_eq!(targets(workflow, "direction.proposed", Some("planning")), vec!["canvas"]);
        let answered = route_workflow_event(workflow, "work.reported", Some("engineering"));
        assert_eq!(answered[0].from.map(|node| node.id.as_str()), Some("engineering"));
    }

    #[test]
    fn a_saved_workflow_routes_to_its_own_entry_and_gets_no_extra_nodes() {
        let saved: ProjectWorkflow = crate::parse(&json!({
            "version": 1, "name": "Lean", "links": [],
            "nodes": [{ "id": "engineering", "title": "Engineering", "plugin": "autopilot.engineering", "view": "autopilot.engineering/view", "order": 0, "lead": true }]
        }))
        .unwrap();
        assert_eq!(workflow_entry(&saved).map(|node| node.id.as_str()), Some("engineering"));
        assert_eq!(targets(&saved, "work.reported", None), vec!["engineering"]);
        assert_eq!(saved.nodes.len(), 1);
    }

    #[test]
    fn a_workflow_saved_with_a_separate_return_link_still_routes() {
        let legacy = workflow_with_links(json!([
            { "from": "planning", "to": "engineering", "trigger": "ticket.ready" },
            { "from": "engineering", "to": "planning", "label": "Worker reports", "trigger": "work.reported" }
        ]));
        assert_eq!(targets(&legacy, "work.reported", Some("engineering")), vec!["planning"]);
        let mut bad = serde_json::to_value(default_project_workflow()).unwrap();
        bad["links"] = json!([{ "from": "planning", "to": "engineering", "response": "Reports" }]);
        assert!(crate::parse::<ProjectWorkflow>(&bad).is_err());
        assert_eq!(link_trigger(None, Some("Approved designs")).as_deref(), Some("design.approved"));
        assert_eq!(link_trigger(Some("ticket.ready"), Some("Approved designs")).as_deref(), Some("ticket.ready"));
    }

    #[test]
    fn a_container_that_does_not_subscribe_gets_nothing_and_the_canvas_takes_design_requests() {
        assert!(route_workflow_event(&workflow_with_links(json!([{ "from": "planning", "to": "canvas", "trigger": "ticket.ready" }])), "ticket.ready", Some("planning")).is_empty());
        let canvas = builtin_node_containers().iter().find(|container| container.capability == "canvas").unwrap();
        assert!(canvas.subscribes.iter().any(|event| event == "design.requested"));
        assert!(canvas.emits.iter().any(|event| event == "design.approved"));
        let workflow = workflow_with_links(json!([
            { "from": "planning", "to": "canvas", "trigger": "design.requested" },
            { "from": "canvas", "to": "engineering", "trigger": "design.approved" }
        ]));
        let pairs = |event, source| {
            route_workflow_event(&workflow, event, Some(source)).into_iter().map(|delivery| (delivery.to_id.to_string(), delivery.capability)).collect::<Vec<_>>()
        };
        assert_eq!(pairs("design.requested", "planning"), vec![("canvas".to_string(), Some("canvas".to_string()))]);
        assert_eq!(pairs("design.approved", "canvas"), vec![("engineering".to_string(), Some("engineering".to_string()))]);
    }

    #[test]
    fn a_node_without_saved_values_gets_its_defaults() {
        let design = builtin_node_containers().iter().find(|container| container.capability == "design").unwrap();
        let node = default_project_workflow().nodes.iter().find(|node| node.id == "design").unwrap();
        assert_eq!(node_config(node, &design.options).get("directions"), Some(&json!(4)));
    }
}
