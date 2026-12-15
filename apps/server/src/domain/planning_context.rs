use std::collections::HashMap;

use anyhow::Result;
use autopilot_contracts::applications::project_applications;
use autopilot_contracts::js;
use autopilot_contracts::needs_action::{self as needs_action, NeedsAction, TaskState, Wait};
use autopilot_contracts::pm_reports::PM_REPORT_EVENT;
use autopilot_contracts::workstream_presentation::ACTIVE_WORKSTREAM_STATUSES;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::{iso_opt, stored_json};
use crate::domain::project_notes::{self, NoteFilter};
use crate::domain::project_services;
use crate::domain::task_worker::planning_settings_from;
use crate::domain::ticket_history::{self, ChainState, TicketChain};
use crate::domain::{initiatives, memory, planning, project_mcps, project_tasks, views};

/// How much of a worker's last reply the PM reads.
const WORKSTREAM_REPLY_EXCERPT: usize = 4000;
/// A reading not confirmed for this long is stale.
const REPOSITORY_STALE_AFTER_MS: f64 = 5.0 * 60_000.0;
const DECISION_WORKSTREAM_STATUSES: &[&str] = &["needs_action", "failed"];
const CLOSED_TASK_STATUSES: &[&str] = &["done", "cancelled"];
const INBOX_NOTE_STATUSES: &[&str] = &["raw", "shaping"];
const USAGE_WARNING_PERCENT: f64 = 80.0;
const RECENT_REPORTS: usize = 5;
const SETTLED_WORKSTREAM_STATUSES: &[&str] = &["done", "cancelled"];

pub const TURN_BRIEF_HINT: &str = "This is the turn brief: what needs a decision, what is open or moving, the note inbox and the usable harnesses. Settled history (closed tickets, finished workstreams, processed notes) is only counted. Read the complete live project with `autopilot planning context`, one ticket with `autopilot planning context --input '{\"taskId\":\"…\"}'`, or one workstream's conversation and its worker's full reply with `autopilot planning context --input '{\"workstreamId\":\"…\"}'`, when you need something the brief leaves out. A long conversation is paged: pass the earlierBefore a read returns as before, with the same workstreamId, until hasEarlier is false; archived workstreams read the same way. Before you report that a ticket landed, check its outcome in the complete context: only landed, with mergedChange naming the merged change request, means its change merged, and board.doneWithoutMergedChange lists the tickets marked done with no merged change. The board index is not every ticket: find any ticket, open or settled, by its id, tracker identifier (such as COR-123), title, body or labels with `autopilot planning context --input '{\"query\":\"…\"}'`, and search before saying a ticket the user names does not exist or creating one that may already be there. A workstream's `repository` is its change request and CI as the forge last reported them, and the status can lag them (a change request closed without merging keeps a ready status); `repository.freshness` and `repositorySync` say when each reading was last confirmed, so say how old the information is when it is stale or failing instead of presenting it as current.";

const CONTEXT_READ_FAILED: &str = "Could not read the project planning context. Retry the read; if it keeps failing, report this to the project owner.";

/// A domain refusal keeps its message; anything else is the platform's fault.
pub struct ContextError(pub String);

fn put(out: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        out.insert(key.to_string(), value.clone());
    }
}

fn list(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn count_key(value: Option<&Value>) -> String {
    js::to_string(value).unwrap_or_else(|| "unknown".into())
}

/// For the history the brief does not list.
pub fn count_by(items: &[Value], field: &str) -> Value {
    let mut counts = Map::new();
    for item in items {
        let key = count_key(item.get(field));
        let next = counts.get(&key).and_then(Value::as_i64).unwrap_or(0) + 1;
        counts.insert(key, json!(next));
    }
    Value::Object(counts)
}

fn reading_freshness(checked_at: Option<String>, attempted_at: Option<String>, error: Option<String>, now: f64) -> Value {
    let checked = checked_at.as_deref().and_then(js::parse_date_ms);
    json!({
        "checkedAt": checked_at,
        "attemptedAt": attempted_at,
        "error": error.filter(|error| !error.is_empty()),
        "stale": checked.is_none_or(|checked| now - checked > REPOSITORY_STALE_AFTER_MS),
    })
}

/// By workstream id.
pub async fn repository_freshness(db: &PgPool, workstream_ids: &[String]) -> sqlx::Result<HashMap<String, Map<String, Value>>> {
    let mut result: HashMap<String, Map<String, Value>> = HashMap::new();
    if workstream_ids.is_empty() {
        return Ok(result);
    }
    let now = js::now_ms();
    let rows = sqlx::query("select workstream_id, kind, attempted_at, checked_at, error from repository_readings where workstream_id = any($1::text[])")
        .bind(workstream_ids)
        .fetch_all(db)
        .await?;
    for row in rows {
        let id: String = row.try_get("workstream_id")?;
        let kind: String = row.try_get("kind")?;
        let freshness = reading_freshness(iso_opt(row.try_get("checked_at")?), iso_opt(row.try_get("attempted_at")?), row.try_get("error")?, now);
        result.entry(id).or_default().insert(kind, freshness);
    }
    Ok(result)
}

fn freshness_summary(tracked: &[&Value], trackers: Vec<Value>) -> Value {
    let mut oldest: Option<String> = None;
    let mut stale = Vec::new();
    for workstream in tracked {
        let Some(freshness) = workstream.pointer("/repository/freshness").and_then(Value::as_object) else { continue };
        for (kind, reading) in freshness {
            let checked = reading.get("checkedAt").and_then(Value::as_str);
            if let Some(checked) = checked {
                if oldest.as_deref().is_none_or(|oldest| checked < oldest) {
                    oldest = Some(checked.to_string());
                }
            }
            if reading.get("stale") == Some(&Value::Bool(true)) || js::truthy(reading.get("error")) {
                stale.push(json!({ "workstreamId": workstream["id"], "kind": kind, "checkedAt": reading.get("checkedAt").cloned().unwrap_or(Value::Null), "error": reading.get("error").cloned().unwrap_or(Value::Null) }));
            }
        }
    }
    json!({ "oldestCheckedAt": oldest, "staleAfterSeconds": REPOSITORY_STALE_AFTER_MS / 1000.0, "stale": stale, "trackers": trackers })
}

/// The open workstreams' readings summarised and when each tracker connection last synced.
async fn project_repository_sync(db: &PgPool, project_id: &str, workstreams: &[Value]) -> sqlx::Result<Value> {
    let trackers = sqlx::query(
        "select provider, name, last_synced_at from project_integrations
          where project_id = $1 and enabled = true and provider not in ('jev','config')
          order by created_at asc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| -> sqlx::Result<Value> {
        Ok(json!({
            "provider": row.try_get::<String, _>("provider")?,
            "name": row.try_get::<Option<String>, _>("name")?.unwrap_or_default(),
            "lastSyncedAt": iso_opt(row.try_get("last_synced_at")?),
        }))
    })
    .collect::<sqlx::Result<Vec<_>>>()?;
    let open: Vec<&Value> = workstreams.iter().filter(|workstream| !SETTLED_WORKSTREAM_STATUSES.contains(&text(workstream, "status"))).collect();
    Ok(freshness_summary(&open, trackers))
}

/// As the forge last reported them; null without a branch or link.
fn pm_repository(workstream: &Value, freshness: Option<&Map<String, Value>>) -> Value {
    let branch = workstream.get("branch").and_then(Value::as_str).unwrap_or_default();
    let present = |key: &str| workstream.get(key).is_some_and(|value| !value.is_null());
    let linked = present("prNumber") || present("prUrl");
    if branch.is_empty() && !linked {
        return Value::Null;
    }
    let change = workstream.get("changeRequest").filter(|change| js::truthy(Some(change)));
    let ci = workstream.get("ci").filter(|ci| js::truthy(Some(ci)));
    let field = |value: &Value, key: &str| value.get(key).cloned();
    json!({
        "branch": branch,
        "baseBranch": workstream.get("baseBranch").cloned().unwrap_or(Value::Null),
        "changeRequest": match change {
            Some(change) => {
                let mut out = Map::new();
                put(&mut out, "number", field(change, "number").as_ref());
                put(&mut out, "url", field(change, "url").as_ref());
                put(&mut out, "state", field(change, "state").as_ref());
                put(&mut out, "merged", field(change, "merged").as_ref());
                out.insert("draft".into(), json!(js::truthy(change.get("draft"))));
                put(&mut out, "mergeable", field(change, "mergeable").as_ref());
                put(&mut out, "mergeableState", field(change, "mergeableState").as_ref());
                put(&mut out, "headSha", field(change, "headSha").as_ref());
                Value::Object(out)
            }
            None if linked => json!({
                "number": workstream.get("prNumber").cloned().unwrap_or(Value::Null),
                "url": workstream.get("prUrl").cloned().unwrap_or(Value::Null),
                "state": "not read yet",
            }),
            None => Value::Null,
        },
        "ci": match ci {
            Some(ci) => {
                let mut out = Map::new();
                put(&mut out, "state", field(ci, "state").as_ref());
                put(&mut out, "status", field(ci, "status").as_ref());
                put(&mut out, "conclusion", field(ci, "conclusion").as_ref());
                Value::Object(out)
            }
            None => Value::Null,
        },
        "freshness": freshness.cloned().map(Value::Object).unwrap_or_else(|| json!({})),
    })
}

fn excerpt(value: Option<&Value>, max: usize) -> Value {
    match value.and_then(Value::as_str) {
        Some(text) => json!(js::truncate(text, max)),
        None => Value::Null,
    }
}

fn pm_workstream(workstream: &Value, reply: Option<&String>, freshness: Option<&Map<String, Value>>) -> Value {
    let mut out = Map::new();
    put(&mut out, "id", workstream.get("id"));
    put(&mut out, "projectTaskId", workstream.get("projectTaskId"));
    put(&mut out, "title", workstream.get("title"));
    put(&mut out, "status", workstream.get("status"));
    // Only a read-only step says so (investigation, discovery, review, debt, background): no change request of its own, finished once it reported.
    put(&mut out, "kind", workstream.get("kind"));
    put(&mut out, "attentions", workstream.get("attentions"));
    out.insert("repository".into(), pm_repository(workstream, freshness));
    let latest = match workstream.get("latestRun").filter(|run| js::truthy(Some(run))) {
        Some(run) => {
            let mut latest = Map::new();
            put(&mut latest, "status", run.get("status"));
            put(&mut latest, "adapter", run.get("adapter"));
            put(&mut latest, "model", run.get("model"));
            latest.insert("summary".into(), excerpt(run.get("summary"), WORKSTREAM_REPLY_EXCERPT));
            latest.insert(
                "reply".into(),
                reply.filter(|reply| !reply.is_empty()).map_or(Value::Null, |reply| json!(js::truncate(reply, WORKSTREAM_REPLY_EXCERPT))),
            );
            latest.insert("error".into(), excerpt(run.get("error"), 1000));
            Value::Object(latest)
        }
        None => Value::Null,
    };
    out.insert("latestRun".into(), latest);
    Value::Object(out)
}

/// By workstream id.
pub(crate) async fn latest_workstream_replies(db: &PgPool, workstream_ids: &[String]) -> sqlx::Result<HashMap<String, String>> {
    if workstream_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        "select distinct on (chat_id) chat_id, payload from events
          where chat_surface='workstream' and chat_id = any($1::text[]) and type='agent.message'
          order by chat_id, seq desc",
    )
    .bind(workstream_ids)
    .fetch_all(db)
    .await?;
    let mut replies = HashMap::new();
    for row in rows {
        let payload = stored_json(&row.try_get::<Option<Value>, _>("payload")?.unwrap_or(Value::Null));
        if let Some(text) = payload.get("text").and_then(Value::as_str).filter(|text| !js::trim(text).is_empty()) {
            replies.insert(row.try_get::<String, _>("chat_id")?, text.to_string());
        }
    }
    Ok(replies)
}

/// Each open initiative whole enough to reason about; signed-off ones only counted.
fn initiatives_for_context(initiatives: &[Value]) -> Value {
    let open: Vec<&Value> = initiatives.iter().filter(|initiative| text(initiative, "status") != "signed_off").collect();
    let views: Vec<Value> = open
        .iter()
        .map(|initiative| {
            let mut out = Map::new();
            put(&mut out, "id", initiative.get("id"));
            put(&mut out, "title", initiative.get("title"));
            if js::truthy(initiative.get("owner")) {
                put(&mut out, "owner", initiative.get("owner"));
            }
            put(&mut out, "status", initiative.get("statusLabel"));
            put(&mut out, "headline", initiative.get("headline"));
            let phases: Vec<Value> = list(initiative.get("phases"))
                .iter()
                .filter(|phase| js::truthy(phase.get("required")))
                .map(|phase| {
                    let evidence: Vec<Value> = list(phase.get("evidence")).iter().map(|evidence| evidence.get("label").cloned().unwrap_or(Value::Null)).collect();
                    let mut out = Map::new();
                    put(&mut out, "phase", phase.get("phase"));
                    put(&mut out, "done", phase.get("done"));
                    out.insert("evidence".into(), Value::Array(evidence));
                    put(&mut out, "openItems", phase.get("openItems"));
                    Value::Object(out)
                })
                .collect();
            out.insert("phases".into(), Value::Array(phases));
            let items: Vec<Value> = list(initiative.get("items"))
                .iter()
                .map(|item| {
                    let mut out = Map::new();
                    put(&mut out, "id", item.get("id"));
                    put(&mut out, "kind", item.get("kind"));
                    put(&mut out, "title", item.get("title"));
                    if js::truthy(item.get("owner")) {
                        put(&mut out, "owner", item.get("owner"));
                    }
                    put(&mut out, "state", item.get("stateLabel"));
                    if item.get("taskId").is_some_and(|task| !task.is_null()) {
                        put(&mut out, "taskId", item.get("taskId"));
                    }
                    Value::Object(out)
                })
                .collect();
            out.insert("items".into(), Value::Array(items));
            Value::Object(out)
        })
        .collect();
    json!({ "open": views, "signedOff": initiatives.len() - open.len() })
}

async fn pm_applications(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<Value>> {
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let applications = project_applications(&configuration.map(|configuration| stored_json(&configuration)).unwrap_or(Value::Null));
    if applications.is_empty() {
        return Ok(Vec::new());
    }
    let repos: HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>("select id, name from repos where project_id = $1").bind(project_id).fetch_all(db).await?.into_iter().collect();
    Ok(applications
        .into_iter()
        .map(|application| {
            let repository = application
                .repo_id
                .as_ref()
                .and_then(|id| repos.get(id).map(|name| json!({ "id": id, "name": name })))
                .unwrap_or(Value::Null);
            json!({ "id": application.id, "name": application.name, "repository": repository })
        })
        .collect())
}

/// Presence of each credential, never a value.
async fn pm_mcps(db: &PgPool, project_id: &str) -> Result<Map<String, Value>> {
    let mut conn = db.acquire().await?;
    let Some(view) = project_mcps::list_project_mcps(&mut conn, project_id).await? else { return Ok(Map::new()) };
    let servers: Vec<Value> = view
        .servers
        .iter()
        .map(|mcp| {
            json!({
                "id": mcp.id,
                "name": mcp.name,
                "description": mcp.description,
                "transport": mcp.transport,
                "status": mcp.status,
                "credentials": mcp.credentials.iter().map(|credential| json!({ "envVar": credential.env_var, "label": credential.label, "stored": credential.stored })).collect::<Vec<_>>(),
                "access": mcp.access,
            })
        })
        .collect();
    let mut out = Map::new();
    out.insert("mcpAgents".into(), serde_json::to_value(&view.agents)?);
    out.insert("mcps".into(), Value::Array(servers));
    Ok(out)
}

fn harness_context(harness: &Value, worker_adapter: Option<&str>) -> Value {
    let models: Vec<Value> = list(harness.pointer("/models/models"))
        .iter()
        .take(40)
        .map(|model| {
            let mut out = Map::new();
            put(&mut out, "id", model.get("id"));
            put(&mut out, "label", model.get("label"));
            put(&mut out, "default", model.get("default"));
            Value::Object(out)
        })
        .collect();
    let accounts: Vec<Value> = list(harness.get("instances"))
        .iter()
        .map(|instance| {
            let usage = instance.get("usage").cloned().unwrap_or(Value::Null);
            let windows: Vec<Value> = list(usage.get("windows"))
                .iter()
                .take(4)
                .map(|window| {
                    let mut out = Map::new();
                    for key in ["label", "usedPercent", "resetsAt", "remaining", "unit"] {
                        put(&mut out, key, window.get(key));
                    }
                    Value::Object(out)
                })
                .collect();
            let mut usage_out = Map::new();
            for key in ["status", "plan", "detail", "stale"] {
                put(&mut usage_out, key, usage.get(key));
            }
            usage_out.insert("windows".into(), Value::Array(windows));
            let mut out = Map::new();
            put(&mut out, "profileId", instance.get("profileId"));
            put(&mut out, "name", instance.get("name"));
            put(&mut out, "account", instance.get("account"));
            out.insert("credentialStatus".into(), instance.get("credentialStatus").cloned().unwrap_or(Value::Null));
            out.insert("usage".into(), Value::Object(usage_out));
            Value::Object(out)
        })
        .collect();
    let mut out = Map::new();
    put(&mut out, "adapter", harness.get("adapter"));
    put(&mut out, "name", harness.pointer("/definition/shortName").filter(|name| !name.is_null()).or_else(|| harness.get("name")));
    put(&mut out, "status", harness.get("status"));
    put(&mut out, "detail", harness.get("detail"));
    out.insert("projectWorkerDefault".into(), json!(worker_adapter.is_some() && harness.get("adapter").and_then(Value::as_str) == worker_adapter));
    out.insert("models".into(), Value::Array(models));
    out.insert("accounts".into(), Value::Array(accounts));
    Value::Object(out)
}

/// `workstreams` are the open workstream views whose attention items the ticket's waits are read from.
fn task_context(task: &Value, chains: &HashMap<String, Vec<ticket_history::ChainWorkstream>>, workstreams: &[Value]) -> Value {
    let mut out = Map::new();
    for key in ["id", "title", "status", "kind", "applicationId", "needsDesign"] {
        put(&mut out, key, task.get(key));
    }
    let block = task.get("designBlock").filter(|block| js::truthy(Some(block))).map_or(Value::Null, |block| {
        let mut out = Map::new();
        for key in ["designTaskId", "designTaskTitle", "stage"] {
            put(&mut out, key, block.get(key));
        }
        Value::Object(out)
    });
    out.insert("designBlock".into(), block);
    for key in ["discovery", "investigation", "externalIdentifier", "externalState"] {
        put(&mut out, key, task.get(key));
    }
    let waits = needs_action::of_task(&TaskState::of_json(task, workstreams));
    if !waits.is_empty() {
        out.insert("needsAction".into(), Value::Array(waits.iter().map(NeedsAction::to_json).collect()));
    }
    put(&mut out, "worker", task.pointer("/worker/label"));
    put(&mut out, "workerBlocking", task.pointer("/worker/blocking"));
    put(&mut out, "progress", task.get("progress"));
    let chain = chains.get(text(task, "id")).map(Vec::as_slice).unwrap_or_default();
    let outcome = TicketChain::new(chain).outcome();
    if let Some(flag) = done_without_merged_change(task, &outcome) {
        out.insert("doneWithoutMergedChange".into(), json!(flag));
    }
    out.insert("outcome".into(), outcome);
    if chain.len() > 1 || chain.iter().any(|ws| ws.archived) {
        out.insert("history".into(), TicketChain::new(chain).view(false, &HashMap::new()));
    }
    Value::Object(out)
}

/// A design ticket and a ticket whose chain only reported findings land no change, so they are not flagged.
fn done_without_merged_change(task: &Value, outcome: &Value) -> Option<String> {
    let state = text(outcome, "state");
    let lands_nothing = text(task, "kind") == "design" || state == ChainState::Reported.as_str();
    (text(task, "status") == "done" && state != ChainState::Landed.as_str() && !lands_nothing).then(|| {
        format!("Marked done, but no change merged on any of its workstreams (archived ones included): {}", text(outcome, "detail"))
    })
}

/// A domain refusal keeps its message; a fault is reported as a retry.
pub async fn context(db: &PgPool, project_id: &str, selected_memory: Option<&Value>) -> Result<std::result::Result<Value, ContextError>> {
    match read_context(db, project_id, selected_memory).await {
        Ok(Some(context)) => Ok(Ok(context)),
        Ok(None) => Ok(Err(ContextError("Project not found".into()))),
        Err(err) => {
            eprintln!("[server] reading the planning context of {project_id} failed: {err:#}");
            Ok(Err(ContextError(CONTEXT_READ_FAILED.into())))
        }
    }
}

async fn read_context(db: &PgPool, project_id: &str, selected_memory: Option<&Value>) -> Result<Option<Value>> {
    let Some(project) = views::load_project_view(db, project_id).await? else { return Ok(None) };
    planning::reconcile_delegations(db, project_id).await?;
    let tasks = project_tasks::list_project_task_views(db, &[project_id.to_string()]).await?;
    let owner: String = sqlx::query_scalar("select owner_profile_id from projects where id=$1").bind(project_id).fetch_one(db).await?;
    let workstreams: Vec<Value> = views::list_workstream_views(db, false, &owner)
        .await?
        .into_iter()
        .filter(|workstream| text(workstream, "projectId") == project_id && !js::truthy(workstream.get("archived")))
        .collect();
    let other_projects: Vec<Value> = sqlx::query_as::<_, (String, String)>("select id, name from projects where id<>$1 and owner_profile_id=$2 order by name limit 50")
        .bind(project_id)
        .bind(&owner)
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect();
    let archived_rows = sqlx::query_as::<_, (String, Option<String>, String, String)>(
        "select id, project_task_id, title, status from workstreams where project_id=$1 and archived order by updated_at desc limit 20",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let archived_ids: Vec<String> = archived_rows.iter().map(|(id, ..)| id.clone()).collect();
    let archived_links = ticket_history::links(db, &archived_ids).await?;
    let archived: Vec<Value> = archived_rows
        .into_iter()
        .map(|(id, task, title, status)| {
            let mut entry = json!({ "id": id, "projectTaskId": task, "title": title, "status": status });
            ticket_history::put_links(&mut entry, archived_links.get(&id));
            entry
        })
        .collect();
    let configuration: Value = sqlx::query_scalar::<_, Option<Value>>("select configuration from projects where id=$1")
        .bind(project_id)
        .fetch_optional(db)
        .await?
        .flatten()
        .unwrap_or(Value::Null);
    let settings = serde_json::to_value(planning_settings_from(&configuration))?;
    let worker_adapter = settings.get("workerAdapter").and_then(Value::as_str);
    let harnesses: Vec<Value> = views::list_harness_views(db)
        .await?
        .iter()
        .filter(|harness| js::truthy(harness.get("adapter")))
        .map(|harness| harness_context(harness, worker_adapter))
        .collect();
    let notes: Vec<Value> = project_notes::list(db, project_id, &NoteFilter { include_archived: true, include_dismissed: true, ..NoteFilter::default() })
        .await?
        .iter()
        .map(serde_json::to_value)
        .collect::<serde_json::Result<_>>()?;
    let recent: Vec<Value> = sqlx::query_as::<_, (String, Option<Value>)>(
        "select e.type,e.payload from events e join planning_conversations c on c.id=e.chat_id
          where e.chat_surface in ('planning','breakout') and c.project_id=$1 and e.type in ('user.message','action.result',$2)
          order by e.seq desc limit 30",
    )
    .bind(project_id)
    .bind(PM_REPORT_EVENT)
    .fetch_all(db)
    .await?
    .into_iter()
    .rev()
    .map(|(kind, payload)| {
        let payload = stored_json(&payload.unwrap_or(Value::Null));
        let shown = match payload.get("text").and_then(Value::as_str) {
            Some(text) if kind == PM_REPORT_EVENT => text.to_string(),
            _ => js::stringify(&payload),
        };
        json!({ "type": kind, "payload": js::truncate(&shown, 1200) })
    })
    .collect();
    let pending: Vec<Value> = sqlx::query(
        "select a.id,a.action,a.reason,a.created_at from planning_actions a join planning_conversations c on c.id=a.conversation_id
          where c.project_id=$1 and a.status='pending' order by a.created_at desc limit 20",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| -> sqlx::Result<Value> {
        Ok(json!({
            "id": row.try_get::<String, _>("id")?,
            "action": stored_json(&row.try_get::<Option<Value>, _>("action")?.unwrap_or(Value::Null)),
            "reason": row.try_get::<Option<String>, _>("reason")?,
            "createdAt": iso_opt(row.try_get("created_at")?),
        }))
    })
    .collect::<sqlx::Result<_>>()?;
    let candidates = serde_json::to_value(memory::list_candidates(db, project_id, "pending", 10).await?)?;
    let listed: Vec<&Value> = workstreams.iter().take(50).collect();
    let listed_ids: Vec<String> = listed.iter().map(|workstream| text(workstream, "id").to_string()).collect();
    let replies = latest_workstream_replies(db, &listed_ids).await?;
    let initiative_views = {
        let mut conn = db.acquire().await?;
        initiatives::list_initiatives(&mut conn, project_id).await?
    };
    let initiative_views: Vec<Value> = initiative_views.iter().map(serde_json::to_value).collect::<serde_json::Result<_>>()?;
    let freshness = repository_freshness(db, &listed_ids).await?;
    let links = ticket_history::links(db, &listed_ids).await?;
    let pm_workstreams: Vec<Value> = listed
        .iter()
        .map(|workstream| {
            let id = text(workstream, "id");
            let mut entry = pm_workstream(workstream, replies.get(id), freshness.get(id));
            ticket_history::put_links(&mut entry, links.get(id));
            entry
        })
        .collect();
    let shown_tasks: Vec<String> = tasks.iter().take(100).map(|task| text(task, "id").to_string()).collect();
    let chains = ticket_history::load_chains(db, &shown_tasks).await?;
    let repository_sync = project_repository_sync(db, project_id, &pm_workstreams).await?;
    let plan: Value = sqlx::query("select body, revision, updated_at from planning_plans where project_id=$1")
        .bind(project_id)
        .fetch_optional(db)
        .await?
        .map(|row| -> sqlx::Result<Value> {
            Ok(json!({ "body": row.try_get::<String, _>("body")?, "revision": row.try_get::<i32, _>("revision")?, "updatedAt": iso_opt(row.try_get("updated_at")?) }))
        })
        .transpose()?
        .unwrap_or(Value::Null);

    let mut project_out = Map::new();
    project_out.insert("id".into(), json!(project.id));
    project_out.insert("name".into(), json!(project.name));
    if let Some(description) = &project.description {
        project_out.insert("description".into(), json!(js::truncate(description, 4000)));
    }
    if let Some(repositories) = &project.repositories {
        let repositories: Vec<Value> =
            repositories.iter().map(|repo| json!({ "id": repo.id, "name": repo.name, "defaultBranch": repo.default_branch })).collect();
        project_out.insert("repositories".into(), Value::Array(repositories));
    }
    project_out.insert("applications".into(), Value::Array(pm_applications(db, project_id).await?));
    let declares_services = project_services::declares_services(db, project_id).await?;
    if declares_services {
        project_out.insert("declaresServices".into(), json!(true));
    }
    project_out.extend(pm_mcps(db, project_id).await?);
    project_out.insert(
        "playbook".into(),
        crate::domain::planning_playbook::state(db, project_id).await?,
    );

    let mut out = Map::new();
    out.insert("repositorySync".into(), repository_sync);
    out.insert("plan".into(), plan);
    out.insert("initiatives".into(), initiatives_for_context(&initiative_views));
    out.insert("recentPlanning".into(), Value::Array(recent));
    out.insert("pendingActions".into(), Value::Array(pending));
    out.insert("project".into(), Value::Object(project_out));
    out.insert("settings".into(), settings.clone());
    out.insert("harnesses".into(), Value::Array(harnesses));
    if declares_services {
        out.insert("computers".into(), serde_json::to_value(project_services::computers(db).await?)?);
    }
    out.insert("conventions".into(), settings.get("instructions").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!("")));
    out.insert("taskCount".into(), json!(tasks.len()));
    out.insert(
        "counts".into(),
        json!({ "tasks": count_by(&tasks, "status"), "workstreams": count_by(&workstreams, "status"), "notes": count_by(&notes, "status") }),
    );
    out.insert("tasks".into(), Value::Array(tasks.iter().take(100).map(|task| task_context(task, &chains, &workstreams)).collect()));
    out.insert("noteCount".into(), json!(notes.len()));
    let note_views: Vec<Value> = notes
        .iter()
        .take(100)
        .map(|note| {
            let mut out = Map::new();
            for key in ["id", "title", "status", "excerpt", "producedTickets", "dismissedReason"] {
                put(&mut out, key, note.get(key));
            }
            Value::Object(out)
        })
        .collect();
    out.insert("notes".into(), Value::Array(note_views));
    out.insert("workstreams".into(), Value::Array(pm_workstreams));
    out.insert("archivedWorkstreams".into(), Value::Array(archived));
    out.insert("otherProjects".into(), Value::Array(other_projects));
    if let Some(selection) = selected_memory {
        out.insert("memory".into(), json!({ "memoryIds": selection.get("memoryIds").cloned().unwrap_or(Value::Null), "note": selection.get("note").cloned().unwrap_or(Value::Null) }));
    }
    out.insert("memoryCandidates".into(), candidates);
    out.insert("observedAt".into(), json!(js::now_iso()));
    Ok(Some(Value::Object(out)))
}

/// Drop empty fields so a compact index stays compact.
fn compact(row: &Value) -> Value {
    let Some(map) = row.as_object() else { return row.clone() };
    Value::Object(
        map.iter()
            .filter(|(_, value)| match value {
                Value::Null | Value::Bool(false) => false,
                Value::String(text) => !text.is_empty(),
                Value::Array(items) => !items.is_empty(),
                _ => true,
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

fn compact_of(fields: Vec<(&str, Option<Value>)>) -> Value {
    let mut out = Map::new();
    for (key, value) in fields {
        if let Some(value) = value {
            out.insert(key.to_string(), value);
        }
    }
    compact(&Value::Object(out))
}

fn needs_decision(workstream: &Value) -> bool {
    DECISION_WORKSTREAM_STATUSES.contains(&text(workstream, "status")) || !list(workstream.get("attentions")).is_empty()
}

fn decision_workstream(workstream: &Value) -> Value {
    let run = workstream.get("latestRun").filter(|run| !run.is_null()).cloned().unwrap_or_else(|| json!({}));
    let attentions: Vec<Value> = list(workstream.get("attentions"))
        .iter()
        .map(|attention| {
            compact_of(vec![
                ("kind", attention.get("kind").cloned()),
                ("needsAction", Some(NeedsAction::of_wait(&Wait::of_json(text(workstream, "id"), attention)).to_json())),
                ("severity", attention.get("severity").cloned()),
                ("title", attention.get("title").cloned()),
                ("detail", attention.get("detail").cloned()),
            ])
        })
        .collect();
    compact_of(vec![
        ("id", workstream.get("id").cloned()),
        ("projectTaskId", workstream.get("projectTaskId").cloned()),
        ("title", workstream.get("title").cloned()),
        ("status", workstream.get("status").cloned()),
        ("repository", workstream.get("repository").cloned()),
        ("attentions", Some(Value::Array(attentions))),
        (
            "latestRun",
            Some(compact_of(vec![
                ("status", run.get("status").cloned()),
                ("summary", run.get("summary").cloned()),
                ("reply", run.get("reply").cloned()),
                ("error", run.get("error").cloned()),
            ])),
        ),
    ])
}

fn proposal(pending: &Value) -> Value {
    let action = pending.get("action").cloned().unwrap_or_else(|| json!({}));
    compact_of(vec![
        ("id", pending.get("id").cloned()),
        ("kind", action.get("kind").cloned()),
        ("title", action.get("title").cloned()),
        ("taskId", action.get("taskId").cloned()),
        ("workstreamId", action.get("workstreamId").cloned()),
        ("reason", pending.get("reason").cloned()),
        ("createdAt", pending.get("createdAt").cloned()),
    ])
}

fn harness_account(account: &Value) -> Value {
    let usage = account.get("usage").cloned().unwrap_or_else(|| json!({}));
    let near_limit: Vec<Value> = list(usage.get("windows"))
        .iter()
        .filter(|window| window.get("usedPercent").and_then(Value::as_f64).is_some_and(|used| used >= USAGE_WARNING_PERCENT))
        .cloned()
        .collect();
    let status = usage.get("status").filter(|status| js::truthy(Some(status)) && status.as_str() != Some("ok"));
    compact_of(vec![
        ("profileId", account.get("profileId").cloned()),
        ("name", account.get("name").cloned()),
        ("credentialStatus", account.get("credentialStatus").cloned()),
        ("usage", Some(status.map_or(Value::Null, |status| compact_of(vec![("status", Some(status.clone())), ("detail", usage.get("detail").cloned())])))),
        ("nearLimit", Some(Value::Array(near_limit))),
    ])
}

/// Open tickets, and the closed ones whose landing is in doubt.
fn board(tasks: &[Value], counts: Value) -> Value {
    let mut out = json!({
        "counts": counts,
        "open": tasks.iter().filter(|task| !CLOSED_TASK_STATUSES.contains(&text(task, "status"))).map(compact).collect::<Vec<_>>(),
    });
    let unlanded: Vec<Value> = tasks
        .iter()
        .filter(|task| js::truthy(task.get("doneWithoutMergedChange")))
        .map(|task| {
            compact_of(vec![
                ("id", task.get("id").cloned()),
                ("title", task.get("title").cloned()),
                ("externalIdentifier", task.get("externalIdentifier").cloned()),
                ("discovery", task.get("discovery").cloned()),
                ("outcome", task.get("outcome").cloned()),
            ])
        })
        .collect();
    if !unlanded.is_empty() {
        out["doneWithoutMergedChange"] = Value::Array(unlanded);
    }
    out
}

/// Settled history is only counted.
pub fn turn_brief(context: &Value) -> Value {
    let tasks = list(context.get("tasks"));
    let workstreams = list(context.get("workstreams"));
    let notes = list(context.get("notes"));
    let harnesses = list(context.get("harnesses"));
    let decisions: Vec<Value> = workstreams.iter().filter(|workstream| needs_decision(workstream)).map(decision_workstream).collect();
    let active: Vec<Value> = workstreams
        .iter()
        .filter(|workstream| !needs_decision(workstream) && ACTIVE_WORKSTREAM_STATUSES.contains(&text(workstream, "status")))
        .map(|workstream| {
            compact_of(vec![
                ("id", workstream.get("id").cloned()),
                ("projectTaskId", workstream.get("projectTaskId").cloned()),
                ("title", workstream.get("title").cloned()),
                ("status", workstream.get("status").cloned()),
                ("repository", workstream.get("repository").cloned()),
            ])
        })
        .collect();
    let mut settings = context.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
    let instructions = settings.shift_remove("instructions");
    let counts = context.get("counts");
    let counted = |kind: &str, items: &[Value]| counts.and_then(|counts| counts.get(kind)).filter(|value| !value.is_null()).cloned().unwrap_or_else(|| count_by(items, "status"));
    let ready: Vec<Value> = harnesses
        .iter()
        .filter(|harness| text(harness, "status") == "ready")
        .map(|harness| {
            compact_of(vec![
                ("adapter", harness.get("adapter").cloned()),
                ("name", harness.get("name").cloned()),
                ("projectWorkerDefault", harness.get("projectWorkerDefault").cloned()),
                ("defaultModel", list(harness.get("models")).iter().find(|model| js::truthy(model.get("default"))).and_then(|model| model.get("id").cloned())),
                ("accounts", Some(Value::Array(list(harness.get("accounts")).iter().map(harness_account).collect()))),
            ])
        })
        .collect();
    let unavailable: Vec<Value> = harnesses
        .iter()
        .filter(|harness| text(harness, "status") != "ready")
        .map(|harness| {
            compact_of(vec![("adapter", harness.get("adapter").cloned()), ("name", harness.get("name").cloned()), ("status", harness.get("status").cloned())])
        })
        .collect();
    let reports: Vec<Value> = {
        let all: Vec<&Value> = list(context.get("recentPlanning")).iter().filter(|event| text(event, "type") == PM_REPORT_EVENT).collect();
        all[all.len().saturating_sub(RECENT_REPORTS)..].iter().map(|event| event.get("payload").cloned().unwrap_or(Value::Null)).collect()
    };
    compact_of(vec![
        ("project", context.get("project").cloned()),
        ("instructions", instructions),
        ("settings", Some(Value::Object(settings))),
        ("plan", context.get("plan").cloned()),
        ("initiatives", context.get("initiatives").cloned()),
        (
            "needsDecision",
            Some(compact_of(vec![
                ("proposals", Some(Value::Array(list(context.get("pendingActions")).iter().map(proposal).collect()))),
                ("workstreams", Some(Value::Array(decisions))),
                (
                    "memoryCandidates",
                    Some(Value::Array(
                        list(context.get("memoryCandidates"))
                            .iter()
                            .map(|candidate| {
                                compact_of(vec![
                                    ("id", candidate.get("id").cloned()),
                                    ("statement", candidate.get("statement").cloned()),
                                    ("taskId", candidate.get("taskId").cloned()),
                                ])
                            })
                            .collect(),
                    )),
                ),
            ])),
        ),
        (
            "board",
            Some(board(tasks, counted("tasks", tasks))),
        ),
        ("activeWork", Some(Value::Array(active))),
        ("repositorySync", context.get("repositorySync").cloned()),
        ("workstreamCounts", Some(counted("workstreams", workstreams))),
        (
            "notes",
            Some(json!({
                "counts": counted("notes", notes),
                "inbox": notes
                    .iter()
                    .filter(|note| INBOX_NOTE_STATUSES.contains(&text(note, "status")))
                    .map(|note| compact_of(vec![
                        ("id", note.get("id").cloned()),
                        ("title", note.get("title").cloned()),
                        ("status", note.get("status").cloned()),
                        ("excerpt", note.get("excerpt").cloned()),
                    ]))
                    .collect::<Vec<_>>(),
            })),
        ),
        ("harnesses", Some(json!({ "ready": ready, "unavailable": unavailable }))),
        ("computers", context.get("computers").cloned()),
        ("recentReports", Some(Value::Array(reports))),
        ("memory", context.get("memory").cloned()),
        ("observedAt", context.get("observedAt").cloned()),
    ])
}

/// Follows the hint naming the context tool.
pub fn brief_lines(context: &Value) -> [String; 2] {
    [TURN_BRIEF_HINT.to_string(), js::stringify_pretty(&turn_brief(context))]
}
/// Archived workstreams too, with every run, its harness and error, the latest reply and the change request.
pub async fn ticket_history_view(db: &PgPool, task_id: &str) -> Result<Value> {
    let chains = ticket_history::load_chains(db, &[task_id.to_string()]).await?;
    let chain = chains.get(task_id).map(Vec::as_slice).unwrap_or_default();
    let ids: Vec<String> = chain.iter().map(|ws| ws.id.clone()).collect();
    let replies = latest_workstream_replies(db, &ids).await?;
    Ok(TicketChain::new(chain).view(true, &replies))
}

const WORKSTREAM_CONVERSATION_TYPES: [&str; 4] = ["user.message", "agent.message", "run.failed", "step.status"];
const WORKSTREAM_CONVERSATION_LIMIT: i64 = 80;
pub const WORKSTREAM_NOT_IN_PROJECT: &str = crate::domain::agent_threads::WORKSTREAM_NOT_IN_PROJECT;

/// Archived ones too; `before` (an `earlierBefore` it returned) pages back through older messages until `hasEarlier` is false.
pub async fn workstream_conversation(db: &PgPool, id: &str, project_id: &str, before: Option<i64>) -> Result<std::result::Result<Value, String>> {
    let row: Option<(String, bool)> = sqlx::query_as("select id,archived from workstreams where id=$1 and project_id=$2").bind(id).bind(project_id).fetch_optional(db).await?;
    let Some((workstream_id, archived)) = row else { return Ok(Err(WORKSTREAM_NOT_IN_PROJECT.into())) };
    let view = views::load_workstream_view(db, &workstream_id).await?.unwrap_or_else(|| json!({ "id": workstream_id }));
    let stream_only: Vec<&str> = autopilot_contracts::chat::CHAT_AGENT_STREAM_TYPES.iter().copied().filter(|kind| *kind != "agent.message").collect();
    let mut events = sqlx::query(
        "select e.seq, e.turn_id, e.type, e.payload, e.actor_id, e.created_at from events e
          where e.chat_surface='workstream' and e.chat_id=$1 and e.type <> all($2::text[]) and e.type = any($4::text[])
            and (e.type <> 'agent.message' or e.turn_id is null or not exists (
              select 1 from events x where x.chat_surface=e.chat_surface and x.chat_id=e.chat_id
                 and x.seq>e.seq and x.turn_id=e.turn_id and x.type='agent.message'))
            and ($5::bigint is null or e.seq < $5)
          order by e.seq desc limit $3",
    )
    .bind(&workstream_id)
    .bind(&stream_only)
    .bind(WORKSTREAM_CONVERSATION_LIMIT + 1)
    .bind(&WORKSTREAM_CONVERSATION_TYPES[..])
    .bind(before)
    .fetch_all(db)
    .await?;
    let has_earlier = events.len() as i64 > WORKSTREAM_CONVERSATION_LIMIT;
    events.truncate(WORKSTREAM_CONVERSATION_LIMIT as usize);
    events.reverse();
    let earlier_before = if has_earlier { events.first().map(|event| event.try_get::<i64, _>("seq")).transpose()? } else { None };
    let ids = vec![workstream_id.clone()];
    let replies = latest_workstream_replies(db, &ids).await?;
    let freshness = repository_freshness(db, &ids).await?;
    let mut workstream = pm_workstream(&view, replies.get(&workstream_id), freshness.get(&workstream_id));
    workstream["archived"] = json!(archived);
    ticket_history::put_links(&mut workstream, ticket_history::links(db, &ids).await?.get(&workstream_id));
    if archived {
        if let Some(successor) = ticket_history::live_successor(db, &workstream_id).await? {
            workstream["liveSuccessor"] = json!(successor);
        }
    }
    // The ticket's chain: this workstream's latest run is not the ticket's outcome.
    if let Some(task_id) = view.get("projectTaskId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
        let chains = ticket_history::load_chains(db, &[task_id.to_string()]).await?;
        if let Some(chain) = chains.get(task_id).filter(|chain| chain.len() > 1) {
            workstream["ticketHistory"] = TicketChain::new(chain).view(false, &HashMap::new());
        }
    }
    let newest_reply = events.iter().rposition(|event| event.try_get::<String, _>("type").is_ok_and(|kind| kind == "agent.message"));
    let last = events.len().saturating_sub(1);
    let mut conversation = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let kind: String = event.try_get("type")?;
        let payload = stored_json(&event.try_get::<Option<Value>, _>("payload")?.unwrap_or(Value::Null));
        let actor: Option<String> = event.try_get("actor_id")?;
        let from = match kind.as_str() {
            "agent.message" => "worker",
            "run.failed" | "step.status" => "platform",
            _ if actor.as_deref().is_some_and(|actor| actor.starts_with("planning:")) => "pm",
            _ => "user",
        };
        let text = match kind.as_str() {
            "run.failed" => format!("The run failed: {}", js::to_string(payload.get("error")).unwrap_or_else(|| "no error was recorded".into())),
            "step.status" => js::to_string(payload.get("message")).unwrap_or_default(),
            _ => js::to_string(payload.get("text")).unwrap_or_default(),
        };
        let latest = index == last || Some(index) == newest_reply;
        conversation.push(json!({
            "from": from,
            "runId": event.try_get::<Option<String>, _>("turn_id")?,
            "at": iso_opt(event.try_get("created_at")?),
            "text": js::truncate(&text, if latest { 30000 } else { 4000 }),
        }));
    }
    Ok(Ok(json!({
        "workstream": workstream,
        "hasEarlier": has_earlier,
        "earlierBefore": earlier_before,
        "conversation": conversation,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brief_keeps_what_needs_a_decision_and_counts_the_rest() {
        let context = json!({
            "project": { "id": "p", "name": "P" },
            "settings": { "instructions": "Be brief", "autonomy": "propose" },
            "tasks": [{ "id": "t1", "status": "done", "title": "Old" }, { "id": "t2", "status": "backlog", "title": "New", "kind": "", "needsDesign": false }],
            "workstreams": [
                { "id": "w1", "status": "failed", "attentions": [], "latestRun": { "status": "failed", "error": "boom" } },
                { "id": "w2", "status": "running", "attentions": [] },
                { "id": "w3", "status": "done", "attentions": [] },
            ],
            "notes": [{ "id": "n1", "status": "raw", "title": "Idea", "excerpt": "" }],
            "harnesses": [{ "adapter": "claude", "status": "ready", "models": [{ "id": "opus", "default": true }], "accounts": [{ "profileId": "a", "usage": { "status": "ok", "windows": [{ "usedPercent": 90 }] } }] }],
            "recentPlanning": [{ "type": "pm.report", "payload": "r1" }, { "type": "user.message", "payload": "x" }],
            "pendingActions": [],
            "computers": [{ "name": "Studio", "online": true, "ready": false, "problem": "Docker is not installed on this computer." }],
            "observedAt": "now",
        });
        let brief = turn_brief(&context);
        assert_eq!(brief["computers"][0]["problem"], json!("Docker is not installed on this computer."));
        assert_eq!(brief["instructions"], json!("Be brief"));
        assert_eq!(brief["settings"], json!({ "autonomy": "propose" }));
        assert_eq!(brief["board"]["counts"], json!({ "done": 1, "backlog": 1 }));
        assert_eq!(brief["board"]["open"], json!([{ "id": "t2", "status": "backlog", "title": "New" }]));
        assert_eq!(brief["needsDecision"], json!({ "workstreams": [{ "id": "w1", "status": "failed", "latestRun": { "status": "failed", "error": "boom" } }] }));
        assert_eq!(brief["activeWork"], json!([{ "id": "w2", "status": "running" }]));
        assert_eq!(brief["harnesses"]["ready"], json!([{ "adapter": "claude", "defaultModel": "opus", "accounts": [{ "profileId": "a", "nearLimit": [{ "usedPercent": 90 }] }] }]));
        assert_eq!(brief["recentReports"], json!(["r1"]));
        assert_eq!(brief["notes"]["inbox"], json!([{ "id": "n1", "status": "raw", "title": "Idea" }]));
        assert!(brief["board"].get("doneWithoutMergedChange").is_none());
    }

    #[test]
    fn the_pm_reads_the_shared_needs_action_state() {
        let blocked = json!({ "id": "w1", "status": "needs_action", "attentions": [{ "kind": "approval", "action": "approve", "approvalAction": "discovery_access", "title": "Access" }] });
        let decision = decision_workstream(&blocked);
        assert_eq!(decision["attentions"][0]["needsAction"]["variant"], json!("missing_access"));
        assert_eq!(decision["attentions"][0]["needsAction"]["actions"], json!(["connect_access"]));
        let task = json!({ "id": "t", "discovery": { "status": "options_proposed", "open": true, "label": "Needs you" },
            "workstreams": [{ "id": "w1", "status": "needs_action" }, { "id": "w2", "status": "failed", "title": "Fix" }] });
        let workstreams = [json!({ "id": "w1", "attentions": [{ "id": "a1", "kind": "approval", "action": "approve", "approvalAction": "discovery_choice" }] })];
        let context = task_context(&task, &HashMap::new(), &workstreams);
        let items = context["needsAction"].as_array().expect("the ticket's waits");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["variant"], json!("options"));
        assert_eq!(items[0]["workstreamId"], json!("w1"));
        assert_eq!(items[0]["attentionId"], json!("a1"));
        assert_eq!(items[0]["actions"], json!(["choose"]));
        assert_eq!(items[1]["variant"], json!("failed"));
        assert_eq!(items[1]["workstreamId"], json!("w2"));
    }

    #[test]
    fn a_done_ticket_without_a_merged_change_is_flagged_in_context_and_brief() {
        let archived_merge = ticket_history::ChainWorkstream {
            id: "ws_m".into(),
            title: "Merged".into(),
            kind: "work".into(),
            status: "done".into(),
            archived: true,
            continued_from: None,
            created_at: None,
            pr_number: Some(5),
            pr_url: None,
            change: None,
            runs: vec![],
        };
        let mut unmerged = archived_merge.clone();
        unmerged.id = "ws_u".into();
        unmerged.status = "ready_for_review".into();
        let chains = HashMap::from([("t_landed".to_string(), vec![archived_merge]), ("t_unmerged".to_string(), vec![unmerged])]);
        let tasks = [
            json!({ "id": "t_landed", "status": "done", "title": "Landed", "kind": "feature" }),
            json!({ "id": "t_unmerged", "status": "done", "title": "Not merged", "kind": "feature", "discovery": { "status": "risk_accepted" } }),
            json!({ "id": "t_none", "status": "done", "title": "No work", "kind": "feature" }),
            json!({ "id": "t_design", "status": "done", "title": "Design", "kind": "design" }),
            json!({ "id": "t_open", "status": "backlog", "title": "Open", "kind": "feature" }),
        ];
        let views: Vec<Value> = tasks.iter().map(|task| task_context(task, &chains, &[])).collect();
        assert_eq!(views[0]["outcome"]["state"], "landed");
        assert_eq!(views[0]["outcome"]["mergedChange"]["number"], 5);
        assert!(views[0].get("doneWithoutMergedChange").is_none());
        assert_eq!(views[1]["outcome"]["state"], "not_started");
        assert!(views[1]["doneWithoutMergedChange"].as_str().unwrap().starts_with("Marked done, but no change merged"));
        assert!(views[2]["doneWithoutMergedChange"].is_string());
        assert!(views[3].get("doneWithoutMergedChange").is_none());
        assert_eq!(views[4]["outcome"]["state"], "not_started");
        assert!(views[4].get("doneWithoutMergedChange").is_none());

        let brief = turn_brief(&json!({ "tasks": views }));
        let flagged: Vec<&str> = brief["board"]["doneWithoutMergedChange"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap()).collect();
        assert_eq!(flagged, ["t_unmerged", "t_none"]);
        assert_eq!(brief["board"]["doneWithoutMergedChange"][0]["discovery"], json!({ "status": "risk_accepted" }));
        assert_eq!(brief["board"]["open"][0]["outcome"]["state"], "not_started");
    }
}
