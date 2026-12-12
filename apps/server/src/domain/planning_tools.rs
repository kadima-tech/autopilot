//! The role rules are the server's, not the prompt's: a breakout proposes tickets and works its own sessions, an agent-to-agent thread reads, asks and takes self-applying actions.

use anyhow::Result;
use autopilot_contracts::initiatives::InitiativeOperation;
use autopilot_contracts::domain::{MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE};
use autopilot_contracts::js;
use autopilot_contracts::memory::{MemoryQuery, MemoryTool};
use autopilot_contracts::planning::{PlanningActionInput, PlanningFocus};
use autopilot_contracts::configuration::ConfigurationScope;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::domain::agent_threads::{self, Answerer, Asker};
use crate::domain::configuration::{create_configuration_request, NewConfigurationRequest};
use crate::domain::initiatives::{apply_initiative_operation, InitiativeActor};
use crate::domain::planning_actions::{self, changed, conversation, event, task_in_project, thrown, Planning, Turn, TASK_NOT_IN_PROJECT};
use crate::domain::planning_context::{self, TURN_BRIEF_HINT, WORKSTREAM_NOT_IN_PROJECT};
use crate::domain::planning_turns::Conversation;
use crate::domain::pm_notes::{create_pm_notes, PmNoteDraft, PmNotesInput};
use crate::domain::tool_input::{self, Fields};
use crate::domain::{memory, planning, planning_refinement, project_notes, project_tasks, ticket_history, tools};

const TOOLS: [&str; 10] = ["context", "focus", "action", "plan", "refine", "note", "memory", "config", "initiative", "ask"];
const CONTEXT_READ_FAILED: &str = "Could not read the project planning context. Retry the read; if it keeps failing, report this to the project owner.";
const AGENT_THREAD_TOOL_REFUSED: &str = "This is an agent-to-agent thread: answer the question in your final message. Here you can read context, ask a worker and take board actions your project's autonomy applies by itself; plan and note changes belong to your conversation with the user.";

/// A turn's id, project, conversation, adapter and model.
type TurnFacts = (String, String, String, Option<String>, Option<String>);

/// The running planning turn a tool token belongs to.
pub async fn authorize(db: &PgPool, token: &str) -> Result<Turn> {
    if token.is_empty() {
        return Err(thrown("Missing PM tool token"));
    }
    let row: Option<TurnFacts> = sqlx::query_as(
        "select t.id, c.project_id, t.conversation_id, t.adapter, t.model from chat_turns t join planning_conversations c on c.id = t.conversation_id
          where t.token = $1 and t.status = 'running' and t.expires_at > now() and t.surface = any($2::text[])",
    )
    .bind(token)
    .bind(crate::domain::planning_turns::SURFACES)
    .fetch_optional(db)
    .await?;
    let Some((id, project_id, conversation_id, adapter, model)) = row else { return Err(thrown("Invalid or expired PM tool token")) };
    Ok(Turn { id, project_id, conversation_id, adapter, model })
}

pub fn tool_role(c: &Conversation) -> &'static str {
    match c.kind() {
        "breakout" => "breakout",
        "canvas" => "canvas",
        _ => "pm",
    }
}

pub async fn tool(p: &Planning<'_>, token: &str, body: &Value) -> Result<Value> {
    let db = p.db();
    let tool = match body.get("tool").and_then(Value::as_str).filter(|tool| TOOLS.contains(tool)) {
        Some(tool) => tool,
        None => {
            let values: Vec<String> = TOOLS.iter().map(|tool| format!("\"{tool}\"")).collect();
            return Err(tool_input::zod_error(vec![json!({
                "code": "invalid_value",
                "values": TOOLS,
                "path": ["tool"],
                "message": format!("Invalid option: expected one of {}", values.join("|")),
            })]));
        }
    };
    let input = body.get("input");
    let t = authorize(db, token).await?;
    let c = conversation(db, &t.conversation_id).await?;
    if tools::lease_has_pinned_tools(db, &t.id).await? {
        if let Some(refusal) = tools::check_tool_access(db, &t.id, &t.project_id, tool_role(&c), &format!("planning.{tool}")).await? {
            return Err(thrown(refusal));
        }
    }
    if c.kind() == "breakout" {
        if tool == "plan" {
            return Err(thrown(
                "This breakout can only capture notes, read context, propose new tickets and work its own refinement sessions. Plan changes belong to the PM thread.",
            ));
        }
        if tool == "action" {
            let (_, _, action) = action_request(input)?;
            if !matches!(action, PlanningActionInput::CreateTask(_)) {
                return Err(thrown("This breakout can only propose new tickets. It cannot update the board or start workers."));
            }
        }
    }
    if c.kind() == "agent" && !matches!(tool, "context" | "ask" | "action") {
        return Err(thrown(AGENT_THREAD_TOOL_REFUSED));
    }
    match tool {
        "ask" => {
            if matches!(c.kind(), "breakout" | "canvas") {
                return Err(thrown("Only the project manager asks its workers questions."));
            }
            ask_tool(p, &t, &c, input).await
        }
        "context" => context_tool(db, &t, &c, input).await,
        "plan" => plan_tool(db, &t, &c, input).await,
        "refine" => planning_refinement::refine_tool(p, &t, &c, input).await,
        "note" => note_tool(db, &t, &c, input).await,
        "memory" => memory_tool(db, &t, &c, input).await,
        "initiative" => initiative_tool(db, &t, &c, input).await,
        "config" => config_tool(db, &t, &c, input).await,
        "focus" => focus_tool(db, &t, &c, input).await,
        _ => {
            let (request_key, reason, action) = action_request(input)?;
            planning_actions::propose(p, &t, &c, request_key, reason, action).await
        }
    }
}

/// `actionRequest.parse`: `{ requestKey, reason, action }`.
fn action_request(input: Option<&Value>) -> Result<(String, String, PlanningActionInput)> {
    let mut fields = Fields::new(input);
    let request_key = fields.text("requestKey", true, 1, 120, false);
    let reason = fields.text("reason", true, 1, 2000, false);
    let action = fields.contract::<PlanningActionInput>("action");
    fields.finish()?;
    Ok((request_key.unwrap_or_default(), reason.unwrap_or_default(), action.expect("parsed")))
}

fn context_error(err: anyhow::Error) -> anyhow::Error {
    let message = err.to_string();
    if message == "Project not found" || message == TASK_NOT_IN_PROJECT || message == WORKSTREAM_NOT_IN_PROJECT {
        thrown(message)
    } else {
        thrown(CONTEXT_READ_FAILED)
    }
}

/// Refused with the filter it names.
fn context_filter(input: Option<&Value>) -> Result<Map<String, Value>> {
    let refuse = |field: &str, message: &str| thrown(format!("Invalid planning context filter \"{field}\": {message}"));
    let empty = json!({});
    let input = match input {
        None | Some(Value::Null) => &empty,
        Some(input) => input,
    };
    let Some(object) = input.as_object() else {
        let kind = if input.is_array() { "array" } else if input.is_string() { "string" } else if input.is_number() { "number" } else { "boolean" };
        return Err(refuse("input", &format!("Invalid input: expected object, received {kind}")));
    };
    let mut parsed = Map::new();
    for (key, max) in [("taskId", 120), ("query", 500), ("workstreamId", 120)] {
        match object.get(key) {
            None => {}
            Some(Value::String(text)) => {
                let text = js::trim(text);
                if text.is_empty() {
                    return Err(refuse(key, "Too small: expected string to have >=1 characters"));
                }
                if js::length(text) > max {
                    return Err(refuse(key, &format!("Too big: expected string to have <={max} characters")));
                }
                parsed.insert(key.into(), json!(text));
            }
            Some(other) => {
                let kind = match other {
                    Value::Null => "null",
                    Value::Bool(_) => "boolean",
                    Value::Number(_) => "number",
                    Value::Array(_) => "array",
                    _ => "object",
                };
                return Err(refuse(key, &format!("Invalid input: expected string, received {kind}")));
            }
        }
    }
    match object.get("before") {
        None => {}
        Some(Value::Number(number)) if number.as_i64().is_some_and(|before| before > 0) && object.get("workstreamId").is_some() => {
            parsed.insert("before".into(), Value::Number(number.clone()));
        }
        Some(Value::Number(number)) if number.as_i64().is_some_and(|before| before > 0) => {
            return Err(refuse("before", "Pages a workstream's conversation: give it with workstreamId"));
        }
        Some(_) => return Err(refuse("before", "Invalid input: expected a positive integer (earlierBefore from the previous read)")),
    }
    match object.get("turn") {
        None => {}
        Some(Value::String(turn)) if turn == "full" => {
            parsed.insert("turn".into(), json!("full"));
        }
        Some(_) => return Err(refuse("turn", "Invalid input: expected \"full\"")),
    }
    let unknown: Vec<&str> = object.keys().map(String::as_str).filter(|key| !["taskId", "query", "workstreamId", "before", "turn"].contains(key)).collect();
    if !unknown.is_empty() {
        let quoted: Vec<String> = unknown.iter().map(|key| format!("\"{key}\"")).collect();
        let message = if unknown.len() == 1 { format!("Unrecognized key: {}", quoted[0]) } else { format!("Unrecognized keys: {}", quoted.join(", ")) };
        return Err(refuse(&unknown.join(", "), &message));
    }
    Ok(parsed)
}

async fn context_tool(db: &PgPool, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    let filter = context_filter(input)?;
    let read = async {
        if let Some(query) = filter.get("query").and_then(Value::as_str) {
            return Ok(json!({ "ok": true, "result": project_tasks::search_project_tasks(db, &t.project_id, query).await? }));
        }
        if let Some(task_id) = filter.get("taskId").and_then(Value::as_str) {
            let found = task_in_project(db, task_id, &t.project_id).await?;
            let id = js::to_string(found.get("id")).unwrap_or_default();
            let history = planning_context::ticket_history_view(db, &id).await?;
            return Ok(json!({ "ok": true, "result": { "task": project_tasks::get_project_task_view(db, &id).await?, "history": history } }));
        }
        if let Some(workstream_id) = filter.get("workstreamId").and_then(Value::as_str) {
            let conversation = planning_context::workstream_conversation(db, workstream_id, &t.project_id, filter.get("before").and_then(Value::as_i64)).await?.map_err(thrown)?;
            return Ok(json!({ "ok": true, "result": conversation }));
        }
        let selection = memory::injection(db, "pm_turn", &t.id).await?;
        let context = planning_context::context(db, &t.project_id, selection.as_ref()).await?.map_err(|error| thrown(error.0))?;
        let breakout = if c.kind() == "breakout" { planning::breakout_for_conversation(db, &c.id).await? } else { None };
        if filter.get("turn").is_some() {
            let mut result = Map::new();
            if let Some(breakout) = &breakout {
                result.insert("breakout".into(), serde_json::to_value(breakout)?);
            }
            result.insert("hint".into(), json!(TURN_BRIEF_HINT));
            result.insert("brief".into(), planning_context::turn_brief(&context));
            result.insert("conversation".into(), crate::domain::planning_turns::fresh_conversation(db, c).await?);
            return Ok(json!({ "ok": true, "result": result }));
        }
        let result = match breakout {
            Some(breakout) => {
                let mut merged = context.as_object().cloned().unwrap_or_default();
                merged.insert("breakout".into(), serde_json::to_value(breakout)?);
                Value::Object(merged)
            }
            None => context,
        };
        Ok::<Value, anyhow::Error>(json!({ "ok": true, "result": result }))
    };
    read.await.map_err(context_error)
}

async fn plan_tool(db: &PgPool, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    let mut fields = Fields::new(input);
    let body = fields.text("body", true, 1, 30000, false);
    let expected = match fields.raw("expectedRevision") {
        Some(Value::Number(number)) if number.as_i64().is_some_and(|revision| revision >= 0) => number.as_i64(),
        other => {
            fields.issues.push(json!({ "expected": "number", "code": "invalid_type", "path": ["expectedRevision"], "message": format!("Invalid input: expected number, received {}", if other.is_none() { "undefined" } else { "other" }) }));
            None
        }
    };
    let summary = fields.text("summary", true, 1, 500, false);
    fields.finish()?;
    let (body, expected, summary) = (body.unwrap_or_default(), expected.unwrap_or_default(), summary.unwrap_or_default());
    let mut tx = db.begin().await?;
    let revision: Option<i32> = if expected == 0 {
        sqlx::query_scalar("insert into planning_plans(project_id,body) values($1,$2) on conflict(project_id) do nothing returning revision")
            .bind(&t.project_id)
            .bind(&body)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        sqlx::query_scalar("update planning_plans set body=$2,revision=revision+1,updated_at=now() where project_id=$1 and revision=$3 returning revision")
            .bind(&t.project_id)
            .bind(&body)
            .bind(expected as i32)
            .fetch_optional(&mut *tx)
            .await?
    };
    let Some(revision) = revision else { return Err(thrown("The project plan changed. Read context and reconcile with the current plan before updating.")) };
    let payload = json!({ "summary": summary, "revision": revision });
    crate::domain::planning_turns::event_in(&mut tx, c.surface(), &c.id, Some(&t.id), "plan.updated", payload.as_object().unwrap()).await?;
    tx.commit().await?;
    changed(db, &t.project_id, &c.id).await?;
    Ok(json!({ "ok": true, "result": { "plan": planning::plan(db, &t.project_id).await? } }))
}

async fn focus_tool(db: &PgPool, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    let focus: PlanningFocus = tool_input::parse(input)?;
    let mut focus = serde_json::to_value(focus)?;
    if let Some(task_id) = focus.get("taskId").and_then(Value::as_str).map(str::to_string) {
        let found = task_in_project(db, &task_id, &t.project_id).await?;
        focus["taskId"] = json!(js::to_string(found.get("id")).unwrap_or_default());
    }
    if let Some(workstream) = focus.get("workstreamId").and_then(Value::as_str) {
        let found: Option<String> = sqlx::query_scalar("select id from workstreams where id=$1 and project_id=$2").bind(workstream).bind(&t.project_id).fetch_optional(db).await?;
        if found.is_none() {
            return Err(thrown("Workstream does not belong to this project"));
        }
    }
    if let Some(action) = focus.get("actionId").and_then(Value::as_str) {
        let found: Option<String> = sqlx::query_scalar("select id from planning_actions where id=$1 and conversation_id=$2").bind(action).bind(&c.id).fetch_optional(db).await?;
        if found.is_none() {
            return Err(thrown("Decision does not belong to this conversation"));
        }
    }
    event(db, c, Some(&t.id), "panel.focus", focus.clone()).await?;
    changed(db, &t.project_id, &c.id).await?;
    Ok(json!({ "ok": true, "result": { "message": "Planning context panel focused", "focus": focus } }))
}

/// Only presence ever reaches the PM.
async fn config_tool(db: &PgPool, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    if c.kind() != "pm" {
        return Err(thrown("Configuration can only be requested from the PM conversation."));
    }
    let empty = json!({});
    let mut fields = Fields::new(Some(input.filter(|input| !input.is_null()).unwrap_or(&empty)));
    let request_key = fields.text("requestKey", true, 1, 120, false).unwrap_or_default();
    let name = fields.text("name", true, 1, 120, false).unwrap_or_default();
    let purpose = fields.text_or("purpose", true, 0, 2000, "");
    let destination = fields.text("destination", true, 0, 200, true);
    let scope = match fields.raw("scope").and_then(Value::as_str) {
        None | Some("project") => ConfigurationScope::Project,
        Some(_) => ConfigurationScope::Account,
    };
    let secret = fields.flag("secret", true);
    let required = fields.flag("required", false);
    fields.finish()?;
    let destination = destination.unwrap_or_else(|| name.clone());
    let mut tx = db.begin().await?;
    let created = create_configuration_request(
        &mut tx,
        &NewConfigurationRequest {
            project_id: &t.project_id,
            conversation_id: &c.id,
            turn_id: Some(&t.id),
            request_key: &request_key,
            name: &name,
            purpose: &purpose,
            destination: &destination,
            secret,
            required,
            scope,
        },
    )
    .await?;
    tx.commit().await?;
    let (request, created) = created.map_err(thrown)?;
    if created {
        event(db, c, Some(&t.id), "config.requested", json!({ "request": request })).await?;
        changed(db, &t.project_id, &c.id).await?;
    }
    let view = serde_json::to_value(&request)?;
    let configured = view.get("status").and_then(Value::as_str) == Some("set");
    let request_name = js::to_string(view.get("name")).unwrap_or_default();
    let scope = match view.get("valueScope").filter(|scope| !scope.is_null()) {
        Some(scope) => scope.clone(),
        None => view.get("requestedScope").cloned().unwrap_or(Value::Null),
    };
    Ok(json!({
        "ok": true,
        "result": {
            "requestId": view.get("id"),
            "key": view.get("key"),
            "name": request_name,
            "configured": configured,
            "scope": scope,
            "status": view.get("status"),
            "required": view.get("required"),
            "created": created,
            "message": if configured {
                format!("{request_name} is already set. The user can replace or revoke it from the request card; do not ask for the value again.")
            } else {
                format!("Asked the user for {request_name}. Only the presence indicator is available to you.")
            },
        }
    }))
}

/// Only the PM thread writes it.
async fn initiative_tool(db: &PgPool, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    if c.kind() != "pm" {
        return Err(thrown("Only the PM thread keeps initiatives. Read them from context here."));
    }
    let change: InitiativeOperation = tool_input::parse(input)?;
    let actor = InitiativeActor { kind: "pm", id: t.id.clone(), name: "Project manager".into(), conversation_id: Some(c.id.clone()) };
    let (message, initiative, duplicate) = apply_initiative_operation(db, &t.project_id, &change, &actor).await?.map_err(thrown)?;
    changed(db, &t.project_id, &c.id).await?;
    Ok(json!({ "ok": true, "result": { "message": message, "duplicate": duplicate, "initiative": initiative } }))
}

/// Search for the PM and breakouts; assessing is the PM's only.
async fn memory_tool(db: &PgPool, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    let empty = json!({});
    let request: MemoryTool = tool_input::parse(Some(input.filter(|input| !input.is_null()).unwrap_or(&empty)))?;
    match request {
        MemoryTool::Search(search) => {
            let query = MemoryQuery { query: Some(search.query), tag: search.tag, author: None, status: Some(search.status), limit: search.limit, offset: search.offset };
            Ok(json!({ "ok": true, "result": memory::search(db, &t.project_id, &query).await? }))
        }
        MemoryTool::Assess(assess) => {
            if c.kind() != "pm" {
                return Err(thrown("Only a PM conversation can assess and write project memory. Search is still available."));
            }
            let adapter = t.adapter.clone().filter(|adapter| !adapter.is_empty()).unwrap_or_else(|| "pm".into());
            let assessed_by = match t.model.as_deref().filter(|model| !model.is_empty()) {
                Some(model) => format!("{adapter} / {model}"),
                None => adapter,
            };
            let assessed = memory::assess(db, &t.project_id, &t.id, "pm", &assessed_by, &assess).await?;
            changed(db, &t.project_id, &c.id).await?;
            let count = assessed.memories.len();
            Ok(json!({
                "ok": true,
                "result": {
                    "assessmentId": assessed.assessment_id,
                    "memoryIds": assessed.memories.iter().map(|memory| memory.id.clone()).collect::<Vec<_>>(),
                    "memories": assessed.memories.iter().map(|memory| json!({ "id": memory.id, "citation": memory.citation, "statement": memory.statement })).collect::<Vec<_>>(),
                    "duplicate": assessed.duplicate,
                    "message": if assessed.duplicate {
                        "This session was already assessed; no new memory was written.".to_string()
                    } else {
                        format!("Assessed {count} learning{} for this session.", if count == 1 { "" } else { "s" })
                    },
                }
            }))
        }
    }
}

/// File raw notes, or read one in full.
async fn note_tool(db: &PgPool, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    let empty = json!({});
    let raw = input.filter(|input| !input.is_null()).unwrap_or(&empty);
    if raw.get("operation").and_then(Value::as_str) == Some("read") {
        let mut fields = Fields::new(Some(raw));
        let note_id = fields.text("noteId", true, 1, 120, false).unwrap_or_default();
        let unknown: Vec<&String> = raw.as_object().map(|object| object.keys().filter(|key| *key != "operation" && *key != "noteId").collect()).unwrap_or_default();
        if !unknown.is_empty() {
            let keys: Vec<String> = unknown.iter().map(|key| format!("\"{key}\"")).collect();
            fields.issues.push(json!({ "code": "unrecognized_keys", "keys": unknown, "path": [], "message": format!("Unrecognized key{}: {}", if keys.len() == 1 { "" } else { "s" }, keys.join(", ")) }));
        }
        fields.finish()?;
        let note = project_notes::detail(db, &t.project_id, &note_id).await?.ok_or_else(|| thrown("Unknown note in this project. Use an id from the planning context."))?;
        return Ok(json!({ "ok": true, "result": { "note": note } }));
    }
    let mut fields = Fields::new(Some(raw));
    if fields.raw("operation").is_some_and(|operation| operation.as_str() != Some("create")) {
        fields.issues.push(json!({ "code": "invalid_value", "values": ["create"], "path": ["operation"], "message": "Invalid input: expected \"create\"" }));
    }
    let request_key = fields.text("requestKey", true, 1, 120, false).unwrap_or_default();
    let mut notes = Vec::new();
    match fields.raw("notes").and_then(Value::as_array) {
        Some(items) if !items.is_empty() && items.len() <= 50 => {
            for (index, item) in items.iter().enumerate() {
                let mut note = Fields::new(Some(item));
                let title = note.text_or("title", false, 0, MAX_PROJECT_NOTE_TITLE * 2, "");
                let body = note.text_or("body", false, 0, MAX_PROJECT_NOTE_BODY * 2, "");
                let project_id = note.text("projectId", true, 1, 120, true);
                let project = note.text("project", true, 1, 160, true);
                for mut issue in note.issues {
                    if let Some(path) = issue.get_mut("path").and_then(Value::as_array_mut) {
                        path.splice(0..0, [json!("notes"), json!(index)]);
                    }
                    fields.issues.push(issue);
                }
                notes.push(PmNoteDraft { title, body, project_id, project });
            }
        }
        _ => fields.issues.push(json!({ "code": "too_small", "path": ["notes"], "message": "Expected between 1 and 50 notes" })),
    }
    let project_id = fields.text("projectId", true, 1, 120, true);
    let project = fields.text("project", true, 1, 160, true);
    fields.text("reason", true, 1, 500, true);
    fields.finish()?;
    let input = PmNotesInput { conversation_id: &c.id, conversation_project_id: &t.project_id, request_key: &request_key, notes, project_id, project };
    let (result, filed) = create_pm_notes(db, input).await?.map_err(thrown)?;
    for project in filed {
        let mut conn = db.acquire().await?;
        project_notes::announce(&mut conn, &project).await?;
    }
    let created: Vec<Value> = result["created"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            json!({
                "noteId": entry["noteId"], "projectId": entry["projectId"], "projectName": entry["projectName"],
                "title": entry.pointer("/note/title").cloned().unwrap_or(Value::Null), "existed": entry["existed"],
            })
        })
        .collect();
    let failed: Vec<Value> = result["failed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| json!({ "index": entry["index"], "title": entry["title"], "error": entry["error"], "reason": entry["reason"], "candidates": entry["candidates"] }))
        .collect();
    event(db, c, Some(&t.id), "notes.created", json!({ "requestKey": request_key, "created": created, "failed": failed })).await?;
    changed(db, &t.project_id, &c.id).await?;
    Ok(json!({ "ok": true, "result": result }))
}

/// One question to one of the project's workers or another project's PM.
async fn ask_tool(p: &Planning<'_>, t: &Turn, c: &Conversation, input: Option<&Value>) -> Result<Value> {
    let db = p.db();
    let empty = json!({});
    let mut fields = Fields::new(Some(input.filter(|input| !input.is_null()).unwrap_or(&empty)));
    let request_key = fields.text("requestKey", true, 1, 120, false).unwrap_or_default();
    let workstream_id = fields.text("workstreamId", true, 1, 200, true);
    let project_id = fields.text("projectId", true, 1, 200, true);
    let question = fields.text("question", true, 1, 20000, false).unwrap_or_default();
    fields.finish()?;
    if workstream_id.is_some() == project_id.is_some() {
        return Err(thrown(
            "Ask one agent per question: give workstreamId (a worker of this project) or projectId (another project's PM, from context.otherProjects), not both.",
        ));
    }
    let project_name: Option<String> = sqlx::query_scalar("select name from projects where id=$1").bind(&t.project_id).fetch_optional(db).await?;
    let asker = Asker { kind: "pm", surface: c.surface(), chat_id: c.id.clone(), name: agent_threads::pm_name(project_name.as_deref().unwrap_or("Project")) };
    let answerer = match &project_id {
        Some(other) => {
            if c.kind() == "agent" {
                return Err(thrown("In an agent-to-agent thread you can ask a worker, not another PM; answer in your final message."));
            }
            if other == &t.project_id {
                return Err(thrown("That is your own project. Ask another project's PM, or one of your workers (workstreamId)."));
            }
            let found: Option<(String, String)> = sqlx::query_as("select id,name from projects where id=$1").bind(other).fetch_optional(db).await?;
            let (id, name) = found.ok_or_else(|| thrown("Project not found. Use a project id from context.otherProjects."))?;
            Answerer { kind: "pm", id, name: agent_threads::pm_name(&name) }
        }
        None => {
            let found: Option<(String, Option<String>, bool)> = sqlx::query_as("select id,title,archived from workstreams where id=$1 and project_id=$2")
                .bind(workstream_id.as_deref().unwrap_or_default())
                .bind(&t.project_id)
                .fetch_optional(db)
                .await?;
            let (id, title, archived) = found.ok_or_else(|| thrown(WORKSTREAM_NOT_IN_PROJECT))?;
            // An archived workstream continued elsewhere is asked through its live successor.
            let (id, title) = match archived {
                false => (id, title),
                true => match ticket_history::live_successor(db, &id).await? {
                    Some(successor) => {
                        let title: Option<String> = sqlx::query_scalar("select title from workstreams where id=$1").bind(&successor).fetch_one(db).await?;
                        (successor, title)
                    }
                    None => return Err(thrown("This workstream is archived; restore it with unarchive_workstream before asking its worker.")),
                },
            };
            let name = agent_threads::worker_name(title.as_deref().unwrap_or(&id));
            Answerer { kind: "workstream", id, name }
        }
    };
    let answerer_id = answerer.id.clone();
    let mut asked = agent_threads::ask(p.hub, &t.project_id, &asker, &answerer, &question, &request_key, Some(&t.id)).await?;
    changed(db, &t.project_id, &c.id).await?;
    let who = if project_id.is_some() { "The other PM" } else { "The worker" };
    asked["note"] = json!(if asked["status"] == "waiting" {
        format!("{who} is busy; the question goes to it when it is free. Its reply comes back to you in a later turn.")
    } else {
        format!("Asked. {who}'s reply comes back to you in a later turn, which starts by itself; end this turn and say what you asked.")
    });
    if let Some(asked_for) = workstream_id.as_deref().filter(|asked_for| *asked_for != answerer_id) {
        asked["redirectedFrom"] = json!(asked_for);
        asked["note"] = json!(format!(
            "{} Workstream {asked_for} is archived and was continued in {answerer_id}, so the question went to that workstream's worker.",
            asked["note"].as_str().unwrap_or_default()
        ));
    }
    Ok(json!({ "ok": true, "result": asked }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_pages_a_workstream_conversation_only() {
        let parsed = context_filter(Some(&json!({ "workstreamId": "ws_a", "before": 42 }))).unwrap();
        assert_eq!(parsed.get("before"), Some(&json!(42)));
        let alone = context_filter(Some(&json!({ "before": 42 }))).unwrap_err().to_string();
        assert!(alone.contains("give it with workstreamId"), "{alone}");
        for wrong in [json!(0), json!(-3), json!("42"), json!(1.5)] {
            let refused = context_filter(Some(&json!({ "workstreamId": "ws_a", "before": wrong }))).unwrap_err().to_string();
            assert!(refused.contains("Invalid planning context filter \"before\""), "{refused}");
        }
    }
}
