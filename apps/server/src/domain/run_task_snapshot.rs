//! The ticket and context a workstream's latest run started from, set against
//! the ticket as it is now, and capturing it when a run is leased. Port of
//! `workstreamTaskSnapshot`, `captureRunTaskSnapshot` and `ticketBriefPrompt`
//! in `apps/plugin-host/src/domain/run-task-snapshot.ts`, which keeps its copies for
//! the TypeScript run start.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};

use crate::domain::project_tasks::get_project_task_view;

/// `run.error_code` of a run that could not start without its design.
const DESIGN_MISSING: &str = "design_missing";

/// What identifies a ticket's content: its title, description and pinned spec.
fn fingerprint(ticket: &Value) -> String {
    let content = json!([ticket["title"], ticket["objective"], ticket["designSpec"].get("versionId").cloned().unwrap_or(Value::Null)]);
    Sha256::digest(content.to_string().as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A jsonb column as its read model; malformed or absent values are null, never guessed.
fn stored(value: Option<Value>) -> Value {
    match value {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(value @ (Value::Object(_) | Value::Array(_))) => value,
        _ => Value::Null,
    }
}

/// `{ runId, runStatus, taskId, snapshot, current, changed, context, designMissing, contextState }`.
/// Never substitutes live state for a missing snapshot.
pub async fn workstream_task_snapshot(db: &PgPool, workstream_id: &str) -> anyhow::Result<Value> {
    let run = sqlx::query(
        "select r.id, r.status, r.error, r.error_code, r.task_snapshot, r.context_snapshot, w.project_task_id
           from workstreams w
           left join runs r on r.workstream_id = w.id
          where w.id = $1
          order by r.created_at desc, r.attempt desc limit 1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let text = |column: &str| -> sqlx::Result<Option<String>> { run.as_ref().map_or(Ok(None), |row| row.try_get(column)) };
    let json_column = |column: &str| -> sqlx::Result<Value> { Ok(stored(run.as_ref().map(|row| row.try_get::<Option<Value>, _>(column)).transpose()?.flatten())) };
    let snapshot = json_column("task_snapshot")?;
    let context = json_column("context_snapshot")?;
    let task_id = match text("project_task_id")? {
        Some(id) => Value::String(id),
        None => snapshot.get("taskId").cloned().unwrap_or(Value::Null),
    };
    let current = match task_id.as_str().filter(|id| !id.is_empty()) {
        Some(id) => get_project_task_view(db, id).await?,
        None => None,
    };
    let run_id = text("id")?;
    let status = text("status")?;
    let changed = !snapshot.is_null() && current.as_ref().is_none_or(|current| snapshot.get("fingerprint") != Some(&Value::String(fingerprint(current))));
    let context_state = if !context.is_null() {
        "captured"
    } else if run_id.is_none() {
        "none"
    } else if matches!(status.as_deref(), Some("queued" | "pending_approval")) {
        "pending"
    } else {
        "missing"
    };
    let design_missing = (text("error_code")?.as_deref() == Some(DESIGN_MISSING)).then(|| text("error")).transpose()?.map(Option::unwrap_or_default);
    Ok(json!({
        "runId": run_id,
        "runStatus": status,
        "taskId": task_id,
        "snapshot": snapshot,
        "current": current.map(|current| json!({ "id": current["id"], "projectId": current["projectId"], "title": current["title"] })),
        "changed": changed,
        "context": context,
        "designMissing": design_missing,
        "contextState": context_state,
    }))
}

/// `captureRunTaskSnapshot`: the ticket as the run starts, stored once per run
/// (a re-lease keeps the first capture). `None` without a linked ticket.
/// `attachments` are `{ id, name, mimeType, size, readable?, reason? }`.
pub async fn capture_run_task_snapshot(db: &PgPool, run_id: &str, project_task_id: Option<&str>, attachments: &[Value]) -> anyhow::Result<Option<Value>> {
    let Some(project_task_id) = project_task_id.filter(|id| !id.is_empty()) else { return Ok(None) };
    let Some(ticket) = get_project_task_view(db, project_task_id).await? else { return Ok(None) };
    let field = |key: &str| ticket.get(key).cloned().unwrap_or(Value::Null);
    let design_spec = match ticket.get("designSpec").filter(|spec| spec.is_object()) {
        Some(spec) => json!({ "reviewId": spec["reviewId"], "versionId": spec["versionId"], "version": spec["version"], "title": spec["title"] }),
        None => Value::Null,
    };
    let design_ticket = match ticket.get("designTicket").filter(|design| design.is_object()) {
        Some(design) => json!({ "id": design["id"], "title": design["title"] }),
        None => Value::Null,
    };
    let design_for = match ticket.get("designForTaskId").filter(|id| autopilot_contracts::js::truthy(Some(id))) {
        Some(id) => json!({ "id": id, "title": ticket.get("designForTaskTitle").filter(|title| !title.is_null()).cloned().unwrap_or(json!("")) }),
        None => Value::Null,
    };
    let attachments: Vec<Value> = attachments
        .iter()
        .map(|attachment| {
            json!({
                "id": attachment["id"],
                "name": attachment["name"],
                "mimeType": attachment["mimeType"],
                "size": attachment["size"],
                "readable": attachment.get("readable").filter(|readable| !readable.is_null()).cloned().unwrap_or(Value::Bool(true)),
                "reason": attachment.get("reason").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let snapshot = json!({
        "taskId": field("id"),
        "title": field("title"),
        "description": field("objective"),
        "kind": field("kind"),
        "identifier": field("externalIdentifier"),
        "url": field("externalUrl"),
        "state": ticket.get("externalState").and_then(|state| state.get("name")).filter(|name| !name.is_null()).cloned().unwrap_or(Value::Null),
        "designSpec": design_spec,
        "designTicket": design_ticket,
        "designFor": design_for,
        "attachments": attachments,
        "fingerprint": fingerprint(&ticket),
        "capturedAt": autopilot_contracts::js::now_iso(),
    });
    let stored_snapshot: Option<Value> =
        sqlx::query_scalar("update runs set task_snapshot = coalesce(task_snapshot, $2::jsonb) where id = $1 returning task_snapshot")
            .bind(run_id)
            .bind(&snapshot)
            .fetch_optional(db)
            .await?
            .flatten();
    let kept = stored(stored_snapshot);
    Ok(Some(if kept.is_null() { snapshot } else { kept }))
}

/// How much of a ticket's description a run's prompt carries; the rest stays on the ticket.
pub const TICKET_BRIEF_MAX_CHARS: usize = 12_000;

/// `ticketBriefPrompt`: the ticket a run delivers, as prompt text. Empty when
/// the run has no ticket, it has no description, or the objective already carries it.
pub fn ticket_brief_prompt(ticket: Option<&Value>, objective: &str) -> String {
    use autopilot_contracts::js;
    let Some(ticket) = ticket.filter(|ticket| ticket.is_object()) else { return String::new() };
    let description = js::trim(ticket.get("description").and_then(Value::as_str).unwrap_or("")).to_string();
    if description.is_empty() || objective.contains(&description) {
        return String::new();
    }
    let identifier = ticket.get("identifier").and_then(Value::as_str).filter(|id| !id.is_empty());
    let title = js::to_string(ticket.get("title")).unwrap_or_else(|| "undefined".into());
    let name = [identifier.map(str::to_string), Some(format!("\"{title}\""))].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let url = ticket.get("url").and_then(Value::as_str).filter(|url| !url.is_empty());
    let cut = js::length(&description) > TICKET_BRIEF_MAX_CHARS;
    let mut lines = vec![
        String::new(),
        String::new(),
        "## The ticket".to_string(),
        format!("This run delivers ticket {name}{}. Its description when this run started:", url.map(|url| format!(" ({url})")).unwrap_or_default()),
        String::new(),
        if cut { js::truncate(&description, TICKET_BRIEF_MAX_CHARS).trim_end().to_string() } else { description.clone() },
    ];
    if cut {
        lines.push(String::new());
        lines.push(format!(
            "(The description is cut at {TICKET_BRIEF_MAX_CHARS} characters; {}.)",
            url.map_or_else(|| "the rest is on the ticket".to_string(), |url| format!("read the rest at {url}"))
        ));
    }
    lines.join("\n")
}
