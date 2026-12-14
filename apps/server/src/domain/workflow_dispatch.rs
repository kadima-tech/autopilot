use anyhow::Result;
use autopilot_contracts::project_workflow::{project_workflow, ProjectWorkflow, ProjectWorkflowNode};
use autopilot_contracts::discovery::DiscoveryPackage;
use autopilot_contracts::workflow_events::{builtin_node_containers, container_surface, route_workflow_event, workflow_entry, WorkflowDelivery};
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Value};
use sqlx::PgConnection;

use crate::domain::board_start::{self, Overrides};
use crate::domain::{design_tickets, discovery_decisions};
use crate::domain::hosted_commands::Reach;

const DESIGN_REQUESTED: &str = "design.requested";

pub struct WorkflowEvent {
    pub project_id: String,
    pub kind: String,
    pub source_node_id: Option<String>,
    pub payload: Value,
}

impl WorkflowEvent {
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

pub struct Delivered {
    pub deliveries: Vec<Value>,
    pub results: Vec<Value>,
    /// Set when no workstream timeline could take the record yet (a ticket not started).
    pub unplaced: Option<Value>,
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

/// Built-in handlers write in `conn`; plugin handlers run out of process and see only committed rows.
pub fn deliver_workflow_event<'a>(reach: &'a Reach<'a>, conn: Option<&'a mut PgConnection>, event: &'a WorkflowEvent) -> BoxFuture<'a, Result<Delivered>> {
    deliver(reach, conn, event, None)
}

/// Records the delivery on `timeline` when the payload names no workstream; what the nodes receive is unchanged.
pub fn deliver_workflow_event_on<'a>(reach: &'a Reach<'a>, event: &'a WorkflowEvent, timeline: Option<&'a str>) -> BoxFuture<'a, Result<Delivered>> {
    deliver(reach, None, event, timeline)
}

fn deliver<'a>(reach: &'a Reach<'a>, conn: Option<&'a mut PgConnection>, event: &'a WorkflowEvent, timeline: Option<&'a str>) -> BoxFuture<'a, Result<Delivered>> {
    async move {
        let mut pooled: Option<sqlx::pool::PoolConnection<sqlx::Postgres>> = None;
        let conn: &mut PgConnection = match conn {
            Some(conn) => conn,
            None => pooled.insert(reach.db.acquire().await?).as_mut(),
        };
        crate::plugins::refresh_harness_registry(reach.db).await?;
        let view = project_workflow(&configuration(conn, &event.project_id).await?);
        let routed = route_workflow_event(&view.workflow, &event.kind, event.source_node_id.as_deref());
        let mut delivered = Delivered { deliveries: Vec::new(), results: Vec::new(), unplaced: None };
        let sent_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("select clock_timestamp()").fetch_one(&mut *conn).await?;
        let handled = handle_deliveries(reach, conn, event, &routed, &mut delivered).await;
        // Recorded whatever the handlers answered: the event was sent and reached these nodes.
        let record = delivery_record(&view.workflow, event, &routed);
        let placed = match timeline_of(conn, &event.project_id, &event.payload, sent_at).await {
            Ok(None) => timeline_given(conn, &event.project_id, timeline.or_else(|| opened_by(&delivered.results))).await,
            found => found,
        };
        match placed {
            Ok(Some(workstream_id)) => {
                if let Err(err) = record_delivery(conn, &workstream_id, &record).await {
                    eprintln!("[server] could not record the {} delivery on {workstream_id}: {err:#}", event.kind);
                }
            }
            Ok(None) => delivered.unplaced = Some(record),
            Err(err) => eprintln!("[server] could not find where to record the {} delivery: {err:#}", event.kind),
        }
        handled?;
        Ok(delivered)
    }
    .boxed()
}

async fn handle_deliveries(reach: &Reach<'_>, conn: &mut PgConnection, event: &WorkflowEvent, routed: &[WorkflowDelivery<'_>], delivered: &mut Delivered) -> Result<()> {
    for delivery in routed {
        let json = delivery_json(delivery, &event.kind);
        delivered.deliveries.push(json.clone());
        let Some(agent) = delivery.agent.as_deref() else { continue };
        if event.kind == DESIGN_REQUESTED && matches!(container_surface(agent).as_deref(), Some("design" | "canvas")) {
            let directions = delivery.config.get("directions").and_then(Value::as_f64);
            delivered.results.push(design_tickets::ensure_design_ticket(conn, &event.payload, directions).await?);
        }
        if board_starts_here(reach) {
            if event.kind == TICKET_READY && Some(agent) == builtin_agent("engineering") {
                delivered.results.push(engineering_ticket_ready(reach, &event.payload).await?);
            }
            if event.kind == DESIGN_APPROVED && Some(agent) == builtin_agent("engineering") {
                delivered.results.push(engineering_design_approved(reach, &event.payload).await?);
            }
            if event.kind == WORK_STATE_CHANGED && Some(agent) == builtin_agent("engineering") {
                delivered.results.push(engineering_state_changed(reach, &event.payload).await?);
            }
            if event.kind == crate::domain::ci_responder::CI_FAILED_EVENT && Some(agent) == builtin_agent("engineering") {
                delivered.results.push(crate::domain::ci_responder::handle_branch_failed(reach, &event.payload).await?);
            }
            if event.kind == WORK_STATE_CHANGED && Some(agent) == builtin_agent("planning") {
                delivered.results.push(planning_state_changed(reach, &event.project_id, &event.payload).await?);
            }
        }
        let answers = reach
            .host
            .workflow_event(agent, &event.kind, &event.project_id, &event.payload, &json)
            .await
            .map_err(|err| anyhow::anyhow!(err.message))?;
        delivered.results.extend(answers);
    }
    Ok(())
}

const DELIVERED_EVENT: &str = "workflow.delivered";
const DELIVERED_ACTOR: &str = "workflow";

fn node_ref(node: &ProjectWorkflowNode, capability: Option<&str>) -> Value {
    let mut value = json!({ "id": node.id, "title": node.title });
    if let Some(capability) = capability {
        value["capability"] = json!(capability);
    }
    value
}

fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `fallback`: no link carries the event, so the router handed it to the Project Lead.
fn delivery_message(event: &str, from: Option<&str>, reached: &[&str], fallback: bool) -> String {
    let from = from.map(|title| format!(" from {title}")).unwrap_or_default();
    if reached.is_empty() {
        return format!("Workflow: {event}{from} reached no node; no link carries it");
    }
    if fallback {
        return format!("Workflow: {event}{from} went to the Project Lead, {}; no link carries it", listed(reached));
    }
    format!("Workflow: {event}{from} reached {}", listed(reached))
}

fn delivery_record(workflow: &ProjectWorkflow, event: &WorkflowEvent, routed: &[WorkflowDelivery<'_>]) -> Value {
    let from = routed
        .iter()
        .find_map(|delivery| delivery.from)
        .or_else(|| event.source_node_id.as_deref().and_then(|id| workflow.nodes.iter().find(|node| node.id == id)));
    let reached: Vec<&WorkflowDelivery<'_>> = routed.iter().collect();
    let titles: Vec<&str> = reached.iter().map(|delivery| delivery.to.title.as_str()).collect();
    // Every delivery of a linked event leaves the link's other end; the Project Lead's fallback leaves none.
    let fallback = !routed.is_empty() && routed.iter().all(|delivery| delivery.from.is_none());
    let message = delivery_message(&event.kind, from.map(|node| node.title.as_str()), &titles, fallback);
    let mut record = json!({
        "event": event.kind,
        "reached": reached.iter().map(|delivery| node_ref(delivery.to, delivery.capability.as_deref())).collect::<Vec<_>>(),
        "message": message,
    });
    if let Some(from) = from {
        record["from"] = node_ref(from, None);
    }
    record
}

/// Only a workstream the delivery itself opened counts, so an earlier run's timeline never takes a later event.
async fn timeline_of(conn: &mut PgConnection, project_id: &str, payload: &Value, sent_at: chrono::DateTime<chrono::Utc>) -> sqlx::Result<Option<String>> {
    if let Some(id) = payload_text(payload, "workstreamId") {
        return timeline_given(conn, project_id, Some(id)).await;
    }
    let Some(task) = payload_text(payload, "taskId").or_else(|| payload_text(payload, "projectTaskId")) else { return Ok(None) };
    sqlx::query_scalar(
        "select w.id from workstreams w
          where w.project_id = $2
            and w.created_at >= $3
            and (w.project_task_id = $1 or exists (select 1 from node_turns n where n.step_workstream_id = w.id and n.project_task_id = $1))
          order by w.created_at desc, w.id desc limit 1",
    )
    .bind(task)
    .bind(project_id)
    .bind(sent_at)
    .fetch_optional(conn)
    .await
}

async fn timeline_given(conn: &mut PgConnection, project_id: &str, id: Option<&str>) -> sqlx::Result<Option<String>> {
    let Some(id) = id.filter(|id| !id.is_empty()) else { return Ok(None) };
    sqlx::query_scalar("select id from workstreams where id = $1 and project_id = $2").bind(id).bind(project_id).fetch_optional(conn).await
}

fn opened_by(results: &[Value]) -> Option<&str> {
    results.iter().find_map(|result| payload_text(result, "workstreamId"))
}

pub async fn record_delivery(conn: &mut PgConnection, workstream_id: &str, record: &Value) -> Result<()> {
    crate::domain::store::append_workstream(conn, workstream_id, &[(DELIVERED_EVENT, record.clone())], DELIVERED_ACTOR).await.map(drop)
}

const TICKET_READY: &str = "ticket.ready";
const WORK_STATE_CHANGED: &str = "work.state_changed";
pub const DESIGN_APPROVED: &str = "design.approved";
pub const RETURN_TO: &str = "returnTo";

pub fn return_to_engineering(workstream_id: &str, message: &str, actor: &str) -> Value {
    json!({ "workstreamId": workstream_id, "message": message, "actorId": actor })
}

pub async fn links_to_capability(db: &sqlx::PgPool, project_id: &str, event: &str, source_node_id: &str, capability: &str) -> Result<bool> {
    crate::plugins::refresh_harness_registry(db).await?;
    let mut conn = db.acquire().await?;
    let view = project_workflow(&configuration(&mut conn, project_id).await?);
    Ok(workflow_links_to(&view.workflow, event, Some(source_node_id), capability))
}

/// An event no link carries goes to the entry with no `from`, which does not count as a link.
pub fn workflow_links_to(workflow: &ProjectWorkflow, event: &str, source_node_id: Option<&str>, capability: &str) -> bool {
    workflow_carries(workflow, event, source_node_id, Some(capability))
}

pub fn workflow_carries(workflow: &ProjectWorkflow, event: &str, source_node_id: Option<&str>, capability: Option<&str>) -> bool {
    let entry = workflow_entry(workflow).map(|node| node.id.as_str());
    route_workflow_event(workflow, event, source_node_id.or(entry))
        .iter()
        .any(|delivery| delivery.from.is_some() && capability.is_none_or(|capability| delivery.capability.as_deref() == Some(capability)))
}

/// `pr.opened` when the project drew only the opening line out of Engineering, so a fix reaches the review again.
pub fn change_update_event(workflow: &ProjectWorkflow, source_node_id: Option<&str>) -> &'static str {
    // With no Engineering node found, any line carrying the event counts, as delivery does.
    let carried = |event: &str| route_workflow_event(workflow, event, source_node_id).iter().any(|delivery| delivery.from.is_some());
    if !carried("pr.updated") && carried("pr.opened") {
        "pr.opened"
    } else {
        "pr.updated"
    }
}

pub async fn project_change_update_event(db: &sqlx::PgPool, project_id: &str, source_node_id: Option<&str>) -> Result<&'static str> {
    crate::plugins::refresh_harness_registry(db).await?;
    let mut conn = db.acquire().await?;
    let view = project_workflow(&configuration(&mut conn, project_id).await?);
    Ok(change_update_event(&view.workflow, source_node_id))
}

/// True means the project has its own node for that step, so the built-in fallback stays off.
pub fn entry_reaches(configuration: &Value, event: &str, capability: &str) -> bool {
    workflow_links_to(&project_workflow(configuration).workflow, event, None, capability)
}

pub fn own_nodes<'a>(workflow: &'a ProjectWorkflow, event: &str, capabilities: &[&str]) -> Vec<WorkflowDelivery<'a>> {
    let entry = workflow_entry(workflow).map(|node| node.id.as_str());
    route_workflow_event(workflow, event, entry)
        .into_iter()
        .filter(|delivery| delivery.from.is_some())
        .filter(|delivery| delivery.agent.as_deref().is_some_and(|agent| !builtin_node_containers().iter().any(|container| container.id == agent)))
        .filter(|delivery| delivery.capability.as_deref().is_some_and(|capability| capabilities.contains(&capability)))
        .collect()
}

/// `None` when the project has no such node, so the platform's built-in step runs.
pub async fn offer_to_own_nodes(reach: &Reach<'_>, project_id: &str, event: &str, payload: &Value, capabilities: &[&str]) -> Result<Option<Vec<Value>>> {
    crate::plugins::refresh_harness_registry(reach.db).await?;
    let mut conn = reach.db.acquire().await?;
    let view = project_workflow(&configuration(&mut conn, project_id).await?);
    drop(conn);
    let own = own_nodes(&view.workflow, event, capabilities);
    if own.is_empty() {
        return Ok(None);
    }
    let mut answers = Vec::new();
    for delivery in &own {
        let Some(agent) = delivery.agent.as_deref() else { continue };
        let json = delivery_json(delivery, event);
        answers.extend(reach.host.workflow_event(agent, event, project_id, payload, &json).await.map_err(|err| anyhow::anyhow!(err.message))?);
    }
    Ok(Some(answers))
}

/// Work sent back via `returnTo` arrives as a message, so the same engineer picks it up on the same branch.
async fn engineering_state_changed(reach: &Reach<'_>, payload: &Value) -> Result<Value> {
    let Some(back) = payload.get(RETURN_TO).filter(|back| back.is_object()) else { return Ok(Value::Null) };
    let (Some(workstream_id), Some(message)) = (payload_text(back, "workstreamId"), payload_text(back, "message")) else {
        return Ok(json!({ "returned": false, "error": "The returned work names no workstream or says nothing to do." }));
    };
    let actor = payload_text(back, "actorId").unwrap_or("workflow");
    Ok(match crate::domain::discovery_decisions::message_workstream(reach, workstream_id, message, actor).await? {
        Ok(()) => {
            crate::domain::workstream_steps::link_review_return(reach.db, workstream_id).await?;
            json!({ "returned": true, "workstreamId": workstream_id })
        }
        Err(error) => {
            let error = if error.is_empty() { "The workstream could not be told.".to_string() } else { error };
            json!({ "returned": false, "workstreamId": workstream_id, "error": error })
        }
    })
}

/// Not offered at the entry again: the user's link from Design or Canvas already carried it here.
async fn engineering_design_approved(reach: &Reach<'_>, payload: &Value) -> Result<Value> {
    let Some(task_id) = payload_text(payload, "taskId") else { return Ok(Value::Null) };
    let overrides = Overrides { from_workflow: true, ..Overrides::default() };
    let actor = payload_text(payload, "actorId").unwrap_or("design");
    Ok(match board_start::start_project_task(reach, task_id, actor, "design_approved", overrides).await? {
        Ok(started) => started,
        Err(error) => json!({ "taskId": task_id, "started": false, "startState": "refused", "startError": error }),
    })
}
const CI_RESPONDER_ACTOR: &str = "ci-responder";

/// Board starts need this server to hold the workers' sockets.
fn board_starts_here(reach: &Reach<'_>) -> bool {
    reach.hub.is_some()
}

pub(crate) fn builtin_agent(capability: &str) -> Option<&'static str> {
    builtin_node_containers().iter().find(|container| container.capability == capability).map(|container| container.id.as_str())
}

fn payload_text<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// A red default branch (`start: "immediate"`) starts an engineer without waiting on the project's autonomy.
async fn engineering_ticket_ready(reach: &Reach<'_>, payload: &Value) -> Result<Value> {
    if payload.get("fromDiscovery") == Some(&Value::Bool(true)) {
        let Some(task_id) = payload_text(payload, "taskId") else { return Ok(Value::Null) };
        let overrides = Overrides { repo_id: payload_text(payload, "repoId").map(str::to_string), from_workflow: true, ..Overrides::default() };
        let actor = payload_text(payload, "actorId").unwrap_or("discovery");
        let trigger = payload_text(payload, "trigger").unwrap_or("discovery");
        if let Err(error) = board_start::start_successor(reach, task_id, actor, trigger, overrides).await? {
            crate::plugins::discovery::engineering_not_started(reach, task_id, &error).await?;
        }
        return Ok(Value::Null);
    }
    if payload_text(payload, "start") != Some("immediate") {
        return Ok(Value::Null);
    }
    let (project_id, repo_id, title) = (payload_text(payload, "projectId"), payload_text(payload, "repositoryId"), payload_text(payload, "title"));
    let (Some(project_id), Some(repo_id), Some(title)) = (project_id, repo_id, title) else {
        return Ok(opened(None, None, "refused", "The ticket is missing its repository or title."));
    };
    let objective = payload_text(payload, "objective").unwrap_or_default();
    open_engineering(reach, project_id, repo_id, title, objective).await
}

fn opened(task_id: Option<&str>, workstream_id: Option<&str>, state: &str, message: &str) -> Value {
    json!({ "taskId": task_id, "workstreamId": workstream_id, "state": state, "message": message })
}

pub(crate) async fn open_engineering(reach: &Reach<'_>, project_id: &str, repo_id: &str, title: &str, objective: &str) -> Result<Value> {
    let created = board_start::execute_command(
        reach,
        "projectTask.create",
        json!({ "projectId": project_id, "title": title, "objective": objective, "status": "backlog" }),
        CI_RESPONDER_ACTOR,
    )
    .await?;
    if created["ok"] != Value::Bool(true) {
        let error = created["error"].as_str().unwrap_or("The ticket could not be created.");
        return Ok(opened(None, None, "refused", error));
    }
    let Some(task_id) = created["result"]["taskId"].as_str().filter(|id| !id.is_empty()) else {
        return Ok(opened(None, None, "refused", "The ticket could not be created."));
    };
    let overrides =
        Overrides { repo_id: Some(repo_id.to_string()), objective: Some(objective.to_string()).filter(|text| !text.is_empty()), from_workflow: true, ..Overrides::default() };
    let started = match board_start::start_project_task(reach, task_id, CI_RESPONDER_ACTOR, "ci", overrides).await {
        Ok(Ok(started)) => started,
        Ok(Err(error)) => return Ok(opened(Some(task_id), None, "refused", &error)),
        Err(err) => return Ok(opened(Some(task_id), None, "refused", &format!("{err:#}"))),
    };
    let workstream_id = started["workstreamId"].as_str();
    let state = started["startState"].as_str().unwrap_or_default();
    let message = started["startMessage"].as_str().or_else(|| started["startError"].as_str()).unwrap_or_default();
    match state {
        "started" | "already_running" => Ok(opened(Some(task_id), workstream_id, state, message)),
        "approval" => {
            let Some(approval_id) = started["approvalId"].as_str().filter(|id| !id.is_empty()) else {
                return Ok(opened(Some(task_id), workstream_id, "refused", "The start was waiting for approval and had no approval to release."));
            };
            let released = board_start::execute_command(
                reach,
                "approval.resolve",
                json!({ "approvalId": approval_id, "decision": "approved", "note": "A red default branch starts an engineer without waiting for approval." }),
                CI_RESPONDER_ACTOR,
            )
            .await?;
            if released["ok"] != Value::Bool(true) {
                let error = released["error"].as_str().unwrap_or("The approval could not be released.");
                return Ok(opened(Some(task_id), workstream_id, "refused", error));
            }
            Ok(opened(Some(task_id), workstream_id, "started", "An engineer was started."))
        }
        _ => Ok(opened(Some(task_id), workstream_id, "refused", if message.is_empty() { "The engineer could not be started." } else { message })),
    }
}

fn packages_of(value: Option<&Value>) -> Vec<DiscoveryPackage> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string();
            let (title, risk) = (text("title"), text("risk"));
            let optional = |key: &str| item.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
            (!title.is_empty() && !risk.is_empty()).then(|| DiscoveryPackage { title, risk, repo_id: optional("repoId"), repo_name: optional("repoName") })
        })
        .collect()
}

/// A blocked verdict asks the user for what its blockers name; a split creates the packages and starts none.
async fn planning_state_changed(reach: &Reach<'_>, project_id: &str, payload: &Value) -> Result<Value> {
    let Some(task_id) = payload.get("taskId").and_then(Value::as_str) else { return Ok(Value::Null) };
    match payload.get("verdict").and_then(Value::as_str) {
        Some("blocked") => {
            let hub = reach.hub.ok_or_else(|| anyhow::anyhow!("The worker hub is not running"))?;
            let requests = crate::domain::discovery_requests::requests_of(payload.get("blockers").unwrap_or(&Value::Null));
            let p = crate::domain::planning_actions::Planning::new(hub)?;
            Ok(json!(crate::domain::discovery_requests::request_for_ticket(&p, project_id, task_id, &requests).await?))
        }
        Some("split") => {
            let packages = packages_of(payload.get("children").filter(|children| !children.is_null()).or_else(|| payload.get("packages")));
            if packages.len() < 2 {
                return Ok(Value::Null);
            }
            let lead = discovery_decisions::Packages::Lead { project_id };
            Ok(match discovery_decisions::decide_discovery(reach, task_id, true, packages, "Project lead", lead).await? {
                Ok(decided) => decided.to_value(),
                Err(error) => json!({ "ok": false, "error": error }),
            })
        }
        _ => Ok(Value::Null),
    }
}

pub async fn workflow_entry_node_id(db: &mut PgConnection, project_id: &str) -> sqlx::Result<Option<String>> {
    let view = project_workflow(&configuration(db, project_id).await?);
    Ok(workflow_entry(&view.workflow).map(|node| node.id.clone()))
}

const DISCOVERY_VERDICTS: &[&str] = &["ready", "split", "options", "blocked", "needs_human"];

#[derive(Debug, PartialEq)]
pub enum Gate {
    Start { repo_id: Option<String> },
    Stop(String),
    Pending(String),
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
        return Gate::Pending(pending);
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
        Delivered { deliveries: deliveries.as_array().cloned().unwrap(), results: results.as_array().cloned().unwrap(), unplaced: None }
    }

    #[test]
    fn a_delivery_says_where_the_event_went_or_that_it_went_nowhere() {
        assert_eq!(delivery_message("pr.opened", Some("Engineering"), &["Review"], false), "Workflow: pr.opened from Engineering reached Review");
        assert_eq!(
            delivery_message("pr.merged", Some("Engineering"), &["Review", "Tech debt", "Planning"], false),
            "Workflow: pr.merged from Engineering reached Review, Tech debt and Planning"
        );
        assert_eq!(delivery_message("pr.opened", Some("Engineering"), &[], false), "Workflow: pr.opened from Engineering reached no node; no link carries it");
        assert_eq!(delivery_message("pr.opened", Some("Engineering"), &["Planning"], true), "Workflow: pr.opened from Engineering went to the Project Lead, Planning; no link carries it");
        assert_eq!(delivery_message("design.requested", None, &["Design"], false), "Workflow: design.requested reached Design");
    }

    #[test]
    fn the_record_names_the_nodes_of_the_projects_workflow() {
        let view = project_workflow(&Value::Null);
        let engineering = view.workflow.nodes.iter().find(|node| node.agent.as_deref() == builtin_agent("engineering")).expect("the preset has Engineering");
        let event = |kind: &str, source: Option<&str>| WorkflowEvent { project_id: "proj_1".into(), kind: kind.into(), source_node_id: source.map(str::to_string), payload: json!({}) };
        let ready = event("ticket.ready", view.workflow.entry.as_deref());
        let record = delivery_record(&view.workflow, &ready, &route_workflow_event(&view.workflow, "ticket.ready", ready.source_node_id.as_deref()));
        assert_eq!(record["event"], "ticket.ready");
        assert_eq!(record["reached"][0]["id"], json!(engineering.id));
        assert_eq!(record["reached"][0]["capability"], "engineering");
        assert!(record["from"]["title"].is_string());
        assert!(record["message"].as_str().unwrap().ends_with(&format!("reached {}", engineering.title)), "{record}");
        let opened = event("pr.opened", Some(&engineering.id));
        let record = delivery_record(&view.workflow, &opened, &route_workflow_event(&view.workflow, "pr.opened", Some(&engineering.id)));
        assert_eq!(record["reached"][0]["capability"], "planning");
        assert_eq!(record["from"]["id"], json!(engineering.id));
        assert!(record["message"].as_str().unwrap().contains("went to the Project Lead"), "{record}");
        let mut leaderless = view.workflow.clone();
        leaderless.entry = None;
        leaderless.nodes.iter_mut().for_each(|node| node.lead = false);
        let record = delivery_record(&leaderless, &opened, &route_workflow_event(&leaderless, "pr.opened", Some(&engineering.id)));
        assert_eq!(record["reached"], json!([]));
        assert_eq!(record["from"]["id"], json!(engineering.id));
        assert_eq!(record["message"], json!(format!("Workflow: pr.opened from {} reached no node; no link carries it", engineering.title)));
        autopilot_contracts::events::parse_event(DELIVERED_EVENT, Some(&record)).expect("a valid workflow.delivered payload");
    }

    fn workflow_with(links: &[(&str, &str, &str)]) -> ProjectWorkflow {
        let mut workflow = autopilot_contracts::project_workflow::default_project_workflow().clone();
        let node = |id: &str, plugin: &str, order: u32| serde_json::from_value(json!({ "id": id, "title": id, "plugin": plugin, "agent": format!("{plugin}/agent"), "order": order, "lead": false })).expect("a node");
        workflow.nodes.push(node("discovery", "autopilot.discovery", 4));
        workflow.nodes.push(node("review", "autopilot.review", 5));
        for (from, to, trigger) in links {
            workflow.links.push(serde_json::from_value(json!({ "from": from, "to": to, "trigger": trigger })).expect("a link"));
        }
        workflow
    }

    /// One test, because the plugin containers are process-wide.
    #[test]
    fn the_links_a_user_draws_decide_where_tickets_reviews_and_designs_go() {
        let contribution = |manifest: &str| {
            let manifest: Value = serde_json::from_str(manifest).expect("a manifest");
            (manifest["id"].as_str().unwrap().to_string(), manifest["contributes"][0].clone())
        };
        autopilot_contracts::workflow_events::set_node_containers(vec![
            contribution(include_str!("../../../../plugins/discovery/plugin.json")),
            contribution(include_str!("../../../../plugins/review/plugin.json")),
        ]);

        let preset = workflow_with(&[]);
        assert!(!workflow_links_to(&preset, TICKET_READY, None, "discovery"));
        assert!(workflow_links_to(&preset, TICKET_READY, None, "engineering"));
        assert!(!workflow_links_to(&preset, WORK_STATE_CHANGED, Some("review"), "engineering"), "an unlinked event falls to the entry, which is not a link back");

        let discovering = workflow_with(&[("planning", "discovery", TICKET_READY), ("discovery", "engineering", TICKET_READY)]);
        assert!(workflow_links_to(&discovering, TICKET_READY, None, "discovery"));
        let configuration = json!({ "workflow": serde_json::to_value(&discovering).unwrap() });
        assert!(entry_reaches(&configuration, TICKET_READY, "discovery"));

        let returning = workflow_with(&[("engineering", "review", "pr.opened"), ("review", "engineering", WORK_STATE_CHANGED)]);
        assert!(workflow_links_to(&returning, WORK_STATE_CHANGED, Some("review"), "engineering"));
        assert!(workflow_links_to(&returning, "pr.opened", Some("engineering"), "review"));
        let back = route_workflow_event(&returning, WORK_STATE_CHANGED, Some("review"));
        assert_eq!(back.iter().map(|delivery| delivery.agent.as_deref()).collect::<Vec<_>>(), vec![builtin_agent("engineering")]);

        assert!(workflow_links_to(&preset, DESIGN_APPROVED, Some("design"), "engineering"));
        let judged = workflow_with(&[("design", "discovery", DESIGN_APPROVED)]);
        assert!(workflow_links_to(&judged, DESIGN_APPROVED, Some("design"), "discovery"));

        assert_eq!(change_update_event(&returning, Some("engineering")), "pr.opened");
        let both = workflow_with(&[("engineering", "review", "pr.opened"), ("engineering", "review", "pr.updated")]);
        assert_eq!(change_update_event(&both, Some("engineering")), "pr.updated");
        assert_eq!(change_update_event(&preset, Some("engineering")), "pr.updated", "with no line nothing changes");
        assert_eq!(change_update_event(&returning, None), "pr.opened", "an Engineering node not found by its agent still uses the line");

        assert!(own_nodes(&preset, DESIGN_REQUESTED, &["design", "canvas"]).is_empty());
        assert_eq!(own_nodes(&discovering, TICKET_READY, &["discovery"]).len(), 1);

        autopilot_contracts::workflow_events::set_node_containers(Vec::new());
    }

    #[test]
    fn returned_work_names_the_workstream_and_what_to_do() {
        assert_eq!(return_to_engineering("ws_1", "Fix it", "review"), json!({ "workstreamId": "ws_1", "message": "Fix it", "actorId": "review" }));
    }

    #[test]
    fn the_gate_reads_discoverys_judgement() {
        let engineering = json!([{ "capability": "engineering" }]);
        assert_eq!(discovery_gate(&offered(engineering.clone(), json!([]))), Gate::Passthrough);
        assert!(matches!(discovery_gate(&offered(json!([]), json!([]))), Gate::Stop(error) if error.contains("no link that carries ticket.ready to an Engineering node")));
        let discovery = json!([{ "capability": "discovery" }]);
        assert_eq!(discovery_gate(&offered(discovery.clone(), json!([{ "pending": true }]))), Gate::Pending("Discovery is inspecting this package.".into()));
        assert_eq!(discovery_gate(&offered(discovery.clone(), json!([null]))), Gate::Stop("Discovery received this ticket and did not judge it.".into()));
        assert_eq!(discovery_gate(&offered(discovery.clone(), json!([{ "verdict": "split", "headline": " Split it " }]))), Gate::Stop("Split it".into()));
        let ready = json!([{ "verdict": "ready", "headline": "Go", "repoId": "repo_1", "delivery": { "deliveries": engineering } }]);
        assert_eq!(discovery_gate(&offered(discovery, ready)), Gate::Start { repo_id: Some("repo_1".into()) });
    }

    #[test]
    fn a_red_branch_ticket_is_placed_on_the_workstream_its_engineer_opened() {
        let results = [Value::Null, json!({ "taskId": "ptask_1", "workstreamId": null, "state": "refused" }), json!({ "taskId": "ptask_2", "workstreamId": "ws_2", "state": "started" })];
        assert_eq!(opened_by(&results), Some("ws_2"));
        assert_eq!(opened_by(&results[..2]), None);
    }
}
