//! A ticket's discovery as its views carry it, and the agent's record of it
//! (`autopilot discovery record`). Port of `discoveryViewFromRow` in
//! `apps/api/src/domain/discovery.ts`, of `recordDiscoveryTool`, and of the
//! answer to a choice of approach (`discoveryChoiceAnswer`); the rules and
//! wording are the contracts'. Deciding a discovery and choosing an approach
//! stay in TypeScript: they create tickets, archive workstreams or start and
//! continue runs.

use anyhow::Result;
use autopilot_contracts::discovery::{
    check_discovery_record, discovery_choice_brief, discovery_choice_line, discovery_message, discovery_option_card, discovery_record_block,
    discovery_record_next, discovery_request, discovery_state_label, discovery_waiting, recorded_discovery, ticket_is_bug, DiscoveryOption,
    DiscoveryOptionSize, DiscoveryRecordContext, ReproductionHow, DISCOVERY_OPEN_STATUSES,
};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use sqlx::PgPool;

use crate::db::node_row;
use crate::domain::agent_tools::{AgentRun, Refusal, ToolAnswer};
use crate::domain::ids::new_id;
use crate::domain::store::append_workstream;
use crate::stream;
use serde_json::{json, Map, Value};

/// `String(value ?? "")`.
pub fn js_text(value: Option<&Value>) -> String {
    js::to_string(value).unwrap_or_default()
}

/// `value ? String(value) : null`.
pub fn truthy_text(value: Option<&Value>) -> Option<String> {
    js::truthy(value).then(|| js_text(value))
}

/// Each item as `String(item)`; anything but an array is empty.
pub fn as_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().map(|item| js::to_string(Some(item)).unwrap_or_else(|| "null".to_string())).collect(),
        _ => Vec::new(),
    }
}

/// A JSON column as `asJson` reads it: JSON text is parsed, `null` when it is not JSON.
fn as_json(value: Option<&Value>) -> Value {
    value.map_or(Value::Null, crate::db::stored_json)
}

/// A value `typeof … === "object"` accepts (arrays included), read by key.
fn object(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| value.is_object() || value.is_array())
}

fn as_reproduction(value: Option<&Value>) -> Value {
    let Some(raw) = object(value) else { return Value::Null };
    let Some(how) = raw.get("how").and_then(Value::as_str).filter(|how| ReproductionHow::from_wire(how).is_some()) else { return Value::Null };
    json!({
        "how": how,
        "target": truthy_text(raw.get("target")),
        "command": js_text(raw.get("command")),
        "before": js_text(raw.get("before")),
        "after": js::to_string(raw.get("after")),
        "provedAt": truthy_text(raw.get("provedAt")),
    })
}

fn as_packages(value: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .map(|item| {
            let mut package = Map::new();
            package.insert("title".into(), json!(js_text(item.get("title"))));
            package.insert("risk".into(), json!(js_text(item.get("risk"))));
            for key in ["repoId", "repoName"] {
                if let Some(text) = truthy_text(item.get(key)) {
                    package.insert(key.into(), json!(text));
                }
            }
            Value::Object(package)
        })
        .collect()
}

fn as_options(value: Option<&Value>) -> Vec<DiscoveryOption> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .map(|item| DiscoveryOption {
            title: js_text(item.get("title")),
            changes: js_text(item.get("changes")),
            manual_steps: as_list(item.get("manualSteps")),
            repositories: as_list(item.get("repositories")),
            size: item.get("size").and_then(Value::as_str).filter(|size| DiscoveryOptionSize::from_wire(size).is_some()).unwrap_or("medium").to_string(),
            risk: js_text(item.get("risk")),
            violates: as_list(item.get("violates")),
        })
        .collect()
}

fn as_decision(value: Option<&Value>) -> Value {
    let Some(raw) = object(value) else { return Value::Null };
    json!({
        "kind": if raw.get("kind").and_then(Value::as_str) == Some("split") { "split" } else { "accept_risk" },
        "decidedBy": js_text(raw.get("decidedBy")),
        "decidedAt": js_text(raw.get("decidedAt")),
        "accepted": as_list(raw.get("accepted")),
        "packages": as_packages(raw.get("packages")),
        "createdTaskIds": as_list(raw.get("createdTaskIds")),
    })
}

/// The stored discovery on a ticket row with its option cards and choice in
/// words, or null when the ticket has none or is a design ticket.
pub fn discovery_view_from_row(row: &Map<String, Value>) -> Value {
    if js_text(row.get("kind")).as_str() == "design" {
        return Value::Null;
    }
    let raw = as_json(row.get("discovery"));
    let Some(raw) = raw.as_object() else { return Value::Null };
    let Some((status, label)) = raw.get("status").and_then(Value::as_str).and_then(|status| Some((status, discovery_state_label(status)?))) else {
        return Value::Null;
    };
    let options = as_options(raw.get("options"));
    let choice = object(raw.get("choice")).map(|choice| {
        let option = choice.get("option").and_then(Value::as_f64);
        (option, js_text(choice.get("title")), js_text(choice.get("text")), js_text(choice.get("decidedBy")), js_text(choice.get("decidedAt")))
    });
    let recommendation = raw.get("recommendation").and_then(Value::as_str).filter(|value| ["proceed", "split", "options"].contains(value));
    json!({
        "status": status,
        "inspected": as_list(raw.get("inspected")),
        "couldNotInspect": as_list(raw.get("couldNotInspect")),
        "risks": as_list(raw.get("risks")),
        "summary": js_text(raw.get("summary")),
        "recommendation": recommendation,
        "missingAccess": truthy_text(raw.get("missingAccess")),
        "asked": as_list(raw.get("asked")),
        "unrequestable": truthy_text(raw.get("unrequestable")),
        "packages": as_packages(raw.get("packages")),
        "bug": raw.get("bug") == Some(&Value::Bool(true)),
        "reproduction": as_reproduction(raw.get("reproduction")),
        "decision": as_decision(raw.get("decision")),
        "options": options,
        "constraints": as_list(raw.get("constraints")),
        "choice": choice.as_ref().map(|(option, title, text, by, at)| json!({
            "option": option.map(js::number_value),
            "title": title,
            "text": text,
            "decidedBy": by,
            "decidedAt": at,
        })),
        "workstreamId": truthy_text(raw.get("workstreamId")),
        "updatedAt": js_text(raw.get("updatedAt")),
        "failed": raw.get("failed") == Some(&Value::Bool(true)),
        "label": label,
        "open": DISCOVERY_OPEN_STATUSES.contains(&status),
        "optionCards": options.iter().enumerate().map(|(index, option)| discovery_option_card(option, index)).collect::<Vec<_>>(),
        "choiceLine": choice.as_ref().map(|(option, title, text, ..)| discovery_choice_line(option.map(js::number).as_deref(), title, text)),
    })
}

/// What the agent is told once the user chose (`discoveryChoiceAnswer`), or
/// `None` when the ticket's discovery holds no choice.
pub fn discovery_choice_brief_from_row(row: &Map<String, Value>) -> Option<String> {
    if discovery_view_from_row(row).is_null() {
        return None;
    }
    let raw = as_json(row.get("discovery"));
    let choice = object(raw.get("choice"))?;
    let option = choice.get("option").and_then(Value::as_f64);
    Some(discovery_choice_brief(&as_options(raw.get("options")), &as_list(raw.get("constraints")), option, &js_text(choice.get("text"))))
}

/// The agent's record of what discovery found, put on the ticket and in the
/// run's conversation. A block asks the user for the access it names and
/// options ask them to choose: either opens an approval and answers "pending",
/// and the agent waits on it with `autopilot discovery wait`.
pub async fn record_discovery(db: &PgPool, run: &AgentRun, raw: &Value, can_ask: bool) -> Result<ToolAnswer> {
    let project_task_id = js_text(run.ws.get("project_task_id"));
    let task = match truthy_text(run.ws.get("project_task_id")) {
        Some(id) => sqlx::query("select * from project_tasks where id = $1").bind(id).fetch_optional(db).await?.map(|row| node_row(&row)),
        None => None,
    };
    let applies = task.as_ref().is_some_and(|task| task.get("kind").filter(|kind| !kind.is_null()).is_none_or(|kind| js_text(Some(kind)) != "design"));
    let current = task.as_ref().map(discovery_view_from_row).unwrap_or(Value::Null);
    let state = current.get("status").and_then(Value::as_str).zip(current.get("label").and_then(Value::as_str));
    if let Some(block) = discovery_record_block(applies, state) {
        return Ok(Err(Refusal::new(block)));
    }
    let Some(task) = task else { return Ok(Err(Refusal::new("Discovery has not started on this ticket."))) };
    let metadata = as_json(task.get("external_metadata"));
    let context = DiscoveryRecordContext {
        constraints: as_list(current.get("constraints")),
        asked: as_list(current.get("asked")),
        bug: current["bug"] == Value::Bool(true) || ticket_is_bug(metadata.get("labels"), task.get("objective")),
        can_ask,
    };
    let input = match check_discovery_record(raw, &context) {
        Ok(input) => input,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    let discovery = recorded_discovery(input, &context, &run.workstream_id, &js::now_iso());
    let request = discovery_request(&project_task_id, &discovery);
    let approval_id = request.as_ref().map(|_| new_id("apv"));
    let mut tx = db.begin().await?;
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1")
        .bind(js_text(task.get("id")))
        .bind(discovery.stored())
        .execute(&mut *tx)
        .await?;
    let mut recorded = json!({ "projectTaskId": project_task_id, "status": discovery.status, "message": discovery_message(&discovery) });
    let mut events = Vec::new();
    if let (Some(request), Some(approval_id)) = (&request, &approval_id) {
        sqlx::query(
            "insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
             values ($1,$2,$3,$4,$5,$6::jsonb,'pending')",
        )
        .bind(approval_id)
        .bind(&run.workstream_id)
        .bind(&run.task_id)
        .bind(&run.run_id)
        .bind(&request.action)
        .bind(&request.scope)
        .execute(&mut *tx)
        .await?;
        recorded["approvalId"] = json!(approval_id);
        events.push((
            "approval.requested",
            json!({
                "approvalId": approval_id,
                "runId": run.run_id,
                "action": request.action,
                "title": request.title,
                "detail": request.detail,
                "severity": "normal",
                "scope": request.scope,
            }),
        ));
    }
    events.insert(0, ("discovery.recorded", recorded));
    append_workstream(&mut tx, &run.workstream_id, &events, "worker").await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    let next = discovery_record_next(&discovery.status);
    Ok(Ok(match (request, approval_id) {
        (Some(request), Some(approval_id)) => json!({
            "status": discovery.status,
            "decision": "pending",
            "approvalId": approval_id,
            "message": format!("{next} {}", discovery_waiting(&request.action, &approval_id)),
        }),
        _ => json!({ "status": discovery.status, "message": next }),
    }))
}
