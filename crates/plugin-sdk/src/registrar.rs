//! What a plugin registers, and the calls answered from it.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::Result;

/// A plugin: what it registers. Runs for every call, so it must only register.
pub trait Plugin {
    fn setup(host: &mut Registrar);
}

/// The plugin's own id and version, as installed.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub version: String,
}

/// Who is calling a tool: the run or turn whose lease holds the grant.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolContext {
    pub project_id: String,
    /// The agent role the grant was resolved for (`engineering`, `pm`, `breakout`, …).
    pub role: String,
    pub workstream_id: Option<String>,
    /// The planning conversation whose turn calls; `None` for a run.
    pub conversation_id: Option<String>,
}

/// One project connection a tracker lists tickets for.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrackerContext {
    pub project_id: String,
    /// The connection's settings, including the credential the operator entered.
    pub config: Value,
}

/// One ticket as a tracker reports it. The board keeps a card per ticket, matched by `id`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Ticket {
    /// The tracker's own stable id for the ticket.
    pub id: String,
    /// What people call it (`ENG-12`, `#42`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `backlog`, `planned`, `in_progress`, `in_review`, `done` or `cancelled`; `backlog` when omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A workflow event delivered to one of the plugin's node containers.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkflowEvent {
    pub project_id: String,
    pub payload: Value,
    /// The link that delivered the event, so the handler can emit the next one from this node.
    pub delivery: Option<Value>,
}

/// A parameter an agent passes a tool.
#[derive(Debug, Clone, Serialize)]
pub struct Parameter {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    description: String,
    required: bool,
}

impl Parameter {
    /// `kind` is the JSON type: `string`, `number`, `boolean`, `object` or `array`.
    pub fn new(name: &str, kind: &str, description: &str) -> Parameter {
        Parameter { name: name.into(), kind: kind.into(), description: description.into(), required: false }
    }

    pub fn required(mut self) -> Parameter {
        self.required = true;
        self
    }
}

type ToolHandler = Box<dyn Fn(Value, &ToolContext) -> Result<Value>>;
type TrackerList = Box<dyn Fn(&TrackerContext) -> Result<Vec<Ticket>>>;
type WorkflowHandle = Box<dyn Fn(&WorkflowEvent) -> Result<Value>>;

/// A tool an agent can call with `autopilot tool <plugin>.<id> '<json>'`.
pub struct Tool {
    id: String,
    name: String,
    description: String,
    usage: String,
    permission: String,
    parameters: Vec<Parameter>,
    roles: Vec<String>,
    handler: ToolHandler,
}

impl Tool {
    /// `id` is unique within the plugin; the tool's key is `<plugin id>.<id>`.
    pub fn new(id: &str, name: &str) -> Tool {
        Tool {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            usage: String::new(),
            permission: String::new(),
            parameters: Vec::new(),
            roles: Vec::new(),
            handler: Box::new(|_, _| Err("This tool has no handler".into())),
        }
    }

    pub fn description(mut self, description: &str) -> Tool {
        self.description = description.into();
        self
    }

    /// What the agent is told: when to call it and what to pass.
    pub fn usage(mut self, usage: &str) -> Tool {
        self.usage = usage.into();
        self
    }

    /// The scope it acts in, as `<area>:<action>`, shown where grants are managed.
    pub fn permission(mut self, permission: &str) -> Tool {
        self.permission = permission.into();
        self
    }

    pub fn parameter(mut self, parameter: Parameter) -> Tool {
        self.parameters.push(parameter);
        self
    }

    /// The agent roles granted the tool when it is first registered. A grant revoked later stays revoked.
    pub fn roles(mut self, roles: &[&str]) -> Tool {
        self.roles = roles.iter().map(|role| role.to_string()).collect();
        self
    }

    pub fn handler(mut self, handler: impl Fn(Value, &ToolContext) -> Result<Value> + 'static) -> Tool {
        self.handler = Box::new(handler);
        self
    }

    fn describe(&self) -> Value {
        let mut descriptor = json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "usage": self.usage,
            "permission": self.permission,
            "roles": self.roles,
        });
        if !self.parameters.is_empty() {
            descriptor["parameters"] = json!(self.parameters);
        }
        descriptor
    }
}

struct Tracker {
    id: String,
    label: String,
    list: TrackerList,
}

struct WorkflowHandler {
    agent: String,
    capability: String,
    event: String,
    handle: WorkflowHandle,
}

struct TurnHandler {
    agent: String,
    on_result: Box<dyn Fn(Value) -> Result<Value>>,
}

/// What a plugin registers in `setup`.
#[derive(Default)]
pub struct Registrar {
    plugin: PluginInfo,
    tools: Vec<Tool>,
    trackers: Vec<Tracker>,
    harnesses: Vec<Value>,
    agents: Vec<Value>,
    workflow: Vec<WorkflowHandler>,
    turns: Vec<TurnHandler>,
}

impl Registrar {
    /// The plugin's own id and version.
    pub fn plugin(&self) -> &PluginInfo {
        &self.plugin
    }

    pub fn tool(&mut self, tool: Tool) {
        self.tools.retain(|existing| existing.id != tool.id);
        self.tools.push(tool);
    }

    /// A tracker whose tickets a project's board imports; its provider id is
    /// `<plugin id>.<id>`. Needs the `tasks:write` permission.
    pub fn tracker(&mut self, id: &str, label: &str, list: impl Fn(&TrackerContext) -> Result<Vec<Ticket>> + 'static) {
        self.trackers.retain(|existing| existing.id != id);
        self.trackers.push(Tracker { id: id.into(), label: label.into(), list: Box::new(list) });
    }

    /// Describe a harness the plugin's worker half runs (`HarnessDefinition`).
    /// Needs a worker half and the `worker:execute` permission.
    pub fn harness(&mut self, definition: Value) {
        self.harnesses.push(definition);
    }

    /// Append to what every run or turn in `role` is told. Needs `agents:extend`.
    pub fn extend_agent(&mut self, role: &str, instructions: &str) {
        self.agents.push(json!({ "role": role, "instructions": instructions }));
    }

    /// React to `event` for the node container `agent` (`<plugin id>/<contribution>`).
    ///
    /// `event` may also be a signal, a user action delivered without a link
    /// to every project whose workflow has the node: `signal.pr.merged`,
    /// `signal.pr.closed`, `signal.ticket.moved` or `signal.design.approved`.
    pub fn workflow(&mut self, agent: &str, capability: &str, event: &str, handle: impl Fn(&WorkflowEvent) -> Result<Value> + 'static) {
        self.workflow.push(WorkflowHandler { agent: agent.into(), capability: capability.into(), event: event.into(), handle: Box::new(handle) });
    }

    /// Receive the worker's parsed output of a turn queued for `agent` ([`crate::enqueue_turn`]).
    pub fn turn_result(&mut self, agent: &str, on_result: impl Fn(Value) -> Result<Value> + 'static) {
        self.turns.push(TurnHandler { agent: agent.into(), on_result: Box::new(on_result) });
    }

    /// What `setup` reports to the server.
    pub(crate) fn describe(&self) -> Value {
        json!({
            "tools": self.tools.iter().map(Tool::describe).collect::<Vec<_>>(),
            "trackers": self.trackers.iter().map(|tracker| json!({ "id": tracker.id, "label": tracker.label })).collect::<Vec<_>>(),
            "harnesses": self.harnesses,
            "agents": self.agents,
            "workflow": self.workflow.iter().map(|handler| json!({ "agent": handler.agent, "capability": handler.capability, "event": handler.event })).collect::<Vec<_>>(),
            "turns": self.turns.iter().map(|handler| json!({ "agent": handler.agent })).collect::<Vec<_>>(),
        })
    }

    /// One call from the server, answered by what was registered.
    pub(crate) fn call(&self, method: &str, params: &Value) -> Result<Value> {
        let text = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or_default();
        let parse = |key: &str| serde_json::from_value(params.get(key).cloned().unwrap_or_default()).map_err(|err| err.to_string());
        match method {
            "tool" => {
                let tool = self.tools.iter().find(|tool| tool.id == text("id")).ok_or_else(|| format!("This plugin has no tool \"{}\"", text("id")))?;
                let context: ToolContext = parse("context")?;
                (tool.handler)(params.get("input").cloned().unwrap_or(Value::Null), &context)
            }
            "tracker.list" => {
                let tracker = self.trackers.iter().find(|tracker| tracker.id == text("id")).ok_or_else(|| format!("This plugin has no tracker \"{}\"", text("id")))?;
                let context: TrackerContext = serde_json::from_value(params.clone()).map_err(|err| err.to_string())?;
                Ok(json!((tracker.list)(&context)?))
            }
            "workflow.event" => {
                let (agent, event) = (text("agent"), text("event"));
                let handler = self
                    .workflow
                    .iter()
                    .find(|handler| handler.agent == agent && handler.event == event)
                    .ok_or_else(|| format!("This plugin has no handler for {event} on {agent}"))?;
                let delivered: WorkflowEvent = serde_json::from_value(params.clone()).map_err(|err| err.to_string())?;
                (handler.handle)(&delivered)
            }
            "turns.result" => {
                let handler = self.turns.iter().find(|handler| handler.agent == text("agent")).ok_or_else(|| format!("This plugin has no turn handler for {}", text("agent")))?;
                (handler.on_result)(params.get("result").cloned().unwrap_or(Value::Null))
            }
            _ => Err(format!("Unknown request: {method}")),
        }
    }
}

/// `P`'s registrations, for the plugin the server names.
pub(crate) fn registered<P: Plugin>(plugin: &str) -> Result<Registrar> {
    let plugin: PluginInfo = serde_json::from_str(plugin).map_err(|err| err.to_string())?;
    let mut host = Registrar { plugin, ..Registrar::default() };
    P::setup(&mut host);
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Example;

    impl Plugin for Example {
        fn setup(host: &mut Registrar) {
            let id = host.plugin().id.clone();
            host.extend_agent("engineering", "Read the notes first.");
            host.tool(
                Tool::new("echo", "Echo")
                    .description("Answers what it is sent.")
                    .usage("Input: {\"text\": \"...\"}.")
                    .permission("echo:read")
                    .parameter(Parameter::new("text", "string", "What to echo").required())
                    .roles(&["engineering", "pm"])
                    .handler(move |input, context| Ok(json!({ "plugin": id, "text": input["text"], "role": context.role }))),
            );
            host.tracker("board", "Board", |context| Ok(vec![Ticket { id: "1".into(), title: format!("for {}", context.project_id), ..Ticket::default() }]));
            host.workflow("example/node", "review", "ci.status_changed", |event| Ok(event.payload.clone()));
            host.turn_result("example/node", |result| Ok(json!({ "got": result })));
        }
    }

    fn example() -> Registrar {
        registered::<Example>(r#"{"id":"example.echo","version":"1.0.0"}"#).unwrap()
    }

    #[test]
    fn setup_reports_what_the_server_registers() {
        assert_eq!(
            example().describe(),
            json!({
                "tools": [{
                    "id": "echo", "name": "Echo", "description": "Answers what it is sent.", "usage": "Input: {\"text\": \"...\"}.",
                    "permission": "echo:read", "roles": ["engineering", "pm"],
                    "parameters": [{ "name": "text", "type": "string", "description": "What to echo", "required": true }],
                }],
                "trackers": [{ "id": "board", "label": "Board" }],
                "harnesses": [],
                "agents": [{ "role": "engineering", "instructions": "Read the notes first." }],
                "workflow": [{ "agent": "example/node", "capability": "review", "event": "ci.status_changed" }],
                "turns": [{ "agent": "example/node" }],
            })
        );
    }

    #[test]
    fn calls_reach_the_registered_handlers() {
        let host = example();
        let tool = host.call("tool", &json!({ "id": "echo", "input": { "text": "hi" }, "context": { "projectId": "p1", "role": "pm", "workstreamId": null } })).unwrap();
        assert_eq!(tool, json!({ "plugin": "example.echo", "text": "hi", "role": "pm" }));
        assert_eq!(host.call("tracker.list", &json!({ "id": "board", "projectId": "p1", "config": {} })).unwrap(), json!([{ "id": "1", "title": "for p1" }]));
        assert_eq!(host.call("workflow.event", &json!({ "agent": "example/node", "event": "ci.status_changed", "projectId": "p1", "payload": { "a": 1 } })).unwrap(), json!({ "a": 1 }));
        assert_eq!(host.call("turns.result", &json!({ "agent": "example/node", "result": 3 })).unwrap(), json!({ "got": 3 }));
        assert_eq!(host.call("tool", &json!({ "id": "missing" })).unwrap_err(), "This plugin has no tool \"missing\"");
        assert_eq!(host.call("nope", &json!({})).unwrap_err(), "Unknown request: nope");
    }
}
