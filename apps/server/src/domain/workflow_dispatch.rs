//! Delivering one workflow event along a project's links, with
//! `AUTOPILOT_PLUGIN_HOST=rust`. Port of `deliverWorkflowEvent` and
//! `discoveryGate` in `apps/api/src/domain/workflow-dispatch.ts`.
//!
//! The routing is the contracts' (`route_workflow_event`). Each delivery runs
//! the built-in Design and Canvas containers' `design.requested` handler
//! here (`design_tickets::ensure_design_ticket`, on the caller's transaction
//! when it has one), then every plugin handler subscribed to that container
//! and event, through the plugin host (`PluginHost::workflow_event`). A
//! plugin handler that emits an event asks this server to deliver it
//! (`workflow.deliver`), so nested events take the same path.
//!
//! The TypeScript dispatcher stays for the TypeScript callers that still run
//! in process (planning, the MCP endpoint, the design flows, the chat engine)
//! and for `typescript`.

use anyhow::Result;
use autopilot_contracts::project_workflow::project_workflow;
use autopilot_contracts::workflow_events::{container_surface, route_workflow_event, workflow_entry, WorkflowDelivery};
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Value};
use sqlx::PgConnection;

use crate::domain::design_tickets;
use crate::domain::hosted_commands::Reach;

const DESIGN_REQUESTED: &str = "design.requested";

pub struct WorkflowEvent {
    pub project_id: String,
    pub kind: String,
    pub source_node_id: Option<String>,
    pub payload: Value,
}

impl WorkflowEvent {
    /// `{ projectId, type, sourceNodeId, payload }`, as a plugin handler publishes it.
    pub fn from_value(value: &Value) -> WorkflowEvent {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        WorkflowEvent {
            project_id: text("projectId").unwrap_or_default(),
            kind: text("type").unwrap_or_default(),
            source_node_id: text("sourceNodeId").filter(|id| !id.is_empty()),
            payload: value.get("payload").filter(|payload| payload.is_object()).cloned().unwrap_or_else(|| json!({})),
        }
    }
}

/// `WorkflowPublishResult`: where the event went and what each handler answered.
pub struct Delivered {
    pub deliveries: Vec<Value>,
    pub results: Vec<Value>,
}

impl Delivered {
    pub fn to_value(&self) -> Value {
        json!({ "deliveries": self.deliveries, "results": self.results })
    }
}

fn delivery_json(delivery: &WorkflowDelivery<'_>, trigger: &str) -> Value {
    json!({
        "trigger": trigger,
        "from": delivery.from.map(|node| serde_json::to_value(node).unwrap_or(Value::Null)),
        "to": serde_json::to_value(delivery.to).unwrap_or(Value::Null),
        "agent": delivery.agent,
        "capability": delivery.capability,
        "config": delivery.config,
        "response": delivery.response,
    })
}

async fn configuration(db: &mut PgConnection, project_id: &str) -> sqlx::Result<Value> {
    let found: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    Ok(found.unwrap_or(Value::Null))
}

/// Deliver `event`. `conn` is the caller's transaction, which the built-in
/// handlers write in; plugin handlers run in their own processes and see
/// only what is committed.
pub fn deliver_workflow_event<'a>(reach: &'a Reach<'a>, conn: Option<&'a mut PgConnection>, event: &'a WorkflowEvent) -> BoxFuture<'a, Result<Delivered>> {
    async move {
        let mut pooled: Option<sqlx::pool::PoolConnection<sqlx::Postgres>> = None;
        let conn: &mut PgConnection = match conn {
            Some(conn) => conn,
            None => pooled.insert(reach.db.acquire().await?).as_mut(),
        };
        crate::plugins::refresh_harness_registry(reach.db).await?;
        let view = project_workflow(&configuration(conn, &event.project_id).await?);
        let routed = route_workflow_event(&view.workflow, &event.kind, event.source_node_id.as_deref());
        let mut delivered = Delivered { deliveries: Vec::new(), results: Vec::new() };
        for delivery in &routed {
            let json = delivery_json(delivery, &event.kind);
            delivered.deliveries.push(json.clone());
            let Some(agent) = delivery.agent.as_deref() else { continue };
            if event.kind == DESIGN_REQUESTED && matches!(container_surface(agent).as_deref(), Some("design" | "canvas")) {
                let directions = delivery.config.get("directions").and_then(Value::as_f64);
                delivered.results.push(design_tickets::ensure_design_ticket(conn, &event.payload, directions).await?);
            }
            let answers = reach
                .host
                .workflow_event(agent, &event.kind, &event.project_id, &event.payload, &json)
                .await
                .map_err(|err| anyhow::anyhow!(err.message))?;
            delivered.results.extend(answers);
        }
        Ok(delivered)
    }
    .boxed()
}

/// The Project Lead's node id (`workflowEntryNodeId`).
pub async fn workflow_entry_node_id(db: &mut PgConnection, project_id: &str) -> sqlx::Result<Option<String>> {
    let view = project_workflow(&configuration(db, project_id).await?);
    Ok(workflow_entry(&view.workflow).map(|node| node.id.clone()))
}

const DISCOVERY_VERDICTS: &[&str] = &["ready", "split", "options", "blocked", "needs_human"];

/// What a start does after `ticket.ready` was delivered (`discoveryGate`).
#[derive(Debug, PartialEq)]
pub enum Gate {
    Start { repo_id: Option<String> },
    Stop(String),
    Passthrough,
}

fn trimmed(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

fn capability_reached(deliveries: Option<&Value>, capability: &str) -> bool {
    deliveries.and_then(Value::as_array).is_some_and(|all| all.iter().any(|delivery| delivery.get("capability").and_then(Value::as_str) == Some(capability)))
}

pub fn discovery_gate(offered: &Delivered) -> Gate {
    let reached = |capability: &str| offered.deliveries.iter().any(|delivery| delivery.get("capability").and_then(Value::as_str) == Some(capability));
    if !reached("discovery") {
        if !reached("engineering") {
            return Gate::Stop("This project's workflow has no link that carries ticket.ready to an Engineering node, so engineering does not start. In Workflow, add an Engineering node and link it from Planning.".into());
        }
        return Gate::Passthrough;
    }
    let pending = offered.results.iter().find_map(|result| {
        (result.get("pending") == Some(&Value::Bool(true))).then(|| trimmed(result.get("headline")).unwrap_or_else(|| "Discovery is inspecting this package.".into()))
    });
    if let Some(pending) = pending {
        return Gate::Stop(pending);
    }
    let judged = offered.results.iter().find(|result| {
        result.is_object()
            && result.get("passthrough") != Some(&Value::Bool(true))
            && result.get("pending") != Some(&Value::Bool(true))
            && result.get("verdict").and_then(Value::as_str).is_some_and(|verdict| DISCOVERY_VERDICTS.contains(&verdict))
            && trimmed(result.get("headline")).is_some()
    });
    let Some(judged) = judged else { return Gate::Stop("Discovery received this ticket and did not judge it.".into()) };
    if judged["verdict"] != "ready" {
        return Gate::Stop(trimmed(judged.get("headline")).unwrap_or_default());
    }
    let delivery = judged.get("delivery").filter(|delivery| delivery.is_object());
    if !capability_reached(delivery.and_then(|delivery| delivery.get("deliveries")), "engineering") {
        return Gate::Stop("Discovery is ready for engineering, and this workflow has no link that carries ticket.ready to an engineering node.".into());
    }
    Gate::Start { repo_id: trimmed(judged.get("repoId")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(deliveries: Value, results: Value) -> Delivered {
        Delivered { deliveries: deliveries.as_array().cloned().unwrap(), results: results.as_array().cloned().unwrap() }
    }

    #[test]
    fn the_gate_reads_discoverys_judgement() {
        let engineering = json!([{ "capability": "engineering" }]);
        assert_eq!(discovery_gate(&offered(engineering.clone(), json!([]))), Gate::Passthrough);
        assert!(matches!(discovery_gate(&offered(json!([]), json!([]))), Gate::Stop(error) if error.contains("no link that carries ticket.ready to an Engineering node")));
        let discovery = json!([{ "capability": "discovery" }]);
        assert_eq!(discovery_gate(&offered(discovery.clone(), json!([{ "pending": true }]))), Gate::Stop("Discovery is inspecting this package.".into()));
        assert_eq!(discovery_gate(&offered(discovery.clone(), json!([null]))), Gate::Stop("Discovery received this ticket and did not judge it.".into()));
        assert_eq!(discovery_gate(&offered(discovery.clone(), json!([{ "verdict": "split", "headline": " Split it " }]))), Gate::Stop("Split it".into()));
        let ready = json!([{ "verdict": "ready", "headline": "Go", "repoId": "repo_1", "delivery": { "deliveries": engineering } }]);
        assert_eq!(discovery_gate(&offered(discovery, ready)), Gate::Start { repo_id: Some("repo_1".into()) });
    }
}
