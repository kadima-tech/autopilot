//! The voice agent's and the Head of Product's tools, the spoken-confirmation
//! gate, a voice message's fast tiers and `GET /api/voice/turns`. Port of
//! `VoiceService` (`apps/api/src/domain/voice.ts`).
//!
//! Every tool reuses what the app's own controls call: the board's start
//! (`board_start`), `run.cancel` and `approval.resolve` through the command
//! path, applying and dismissing a PM's proposal (`planning_actions`),
//! routing an instruction to a PM (`supervisor_turns::delegate`) and asking
//! one (`agent_threads::ask`), so autonomy, approvals and scoping are decided
//! in one place.

use std::time::Instant;

use anyhow::Result;
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::js;
use autopilot_contracts::schema::js_string_to_number;
use autopilot_contracts::voice::{supervisor_chat_tools, VOICE_CHAT_ID};
use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::db::{iso_opt, stored_json};
use crate::domain::agent_threads::{self, Answerer, Asker};
use crate::domain::board_start::{self, Overrides};
use crate::domain::chat::ChatError;
use crate::domain::chat_engine::Outgoing;
use crate::domain::ids::new_id;
use crate::domain::jev_routing::{self, JevVoiceIntent, JEV_VOICE_ESCALATE};
use crate::domain::planning_actions::{self, Planning, RepoChoice};
use crate::domain::project_task_start::board_start_requires_approval;
use crate::domain::tool_input::{self, Fields};
use crate::domain::voice::{clip, describe_voice_target, list_voice_pending, resolve_voice_target, spoken_ticket, voice_route};
use crate::domain::voice_fast::{
    spoken_pending, spoken_project_status, spoken_screen, spoken_show, voice_candidates, voice_confirmation_reply, voice_hint, voice_item_target, voice_match_score, voice_options,
    VoiceAction, VoiceScene,
};
use crate::domain::worker_hub::WorkerHub;
use crate::domain::{project_tasks, store, supervisor, supervisor_turns, views};

const CONFIRMATION_TTL_MS: f64 = 5.0 * 60.0 * 1000.0;
const NOT_CONFIRMED: &str = "Not confirmed";
const HEAD_OF_PRODUCT_NAME: &str = "Head of Product";
const STOPPABLE: &str = "('queued','leased','running','recovering','pending_approval')";

fn refused(status: StatusCode, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(ChatError::new(status, message))
}

fn invalid(message: impl Into<String>) -> anyhow::Error {
    refused(StatusCode::BAD_REQUEST, message)
}

fn sha_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn text(value: &Value, key: &str) -> String {
    js::to_string(value.get(key)).unwrap_or_default()
}

/// A turn a tool runs for: the agent's running turn, or the draft of a fast answer.
pub struct ToolTurn {
    pub id: String,
    pub chat_id: String,
    /// A draft's request key: what makes a retried instruction the same instruction.
    pub request: String,
    pub draft: Option<Draft>,
}

/// What a fast answer's handlers added, written with the whole turn once the reply is known.
#[derive(Default)]
pub struct Draft {
    events: Vec<(String, Value)>,
    confirmations: Vec<Value>,
}

/* Reading a tool's input as its zod schema did: the first issue's message. */

fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn first_issue(fields: Fields<'_>) -> Result<()> {
    match fields.issues.first() {
        Some(issue) => Err(invalid(issue["message"].as_str().unwrap_or("Invalid input"))),
        None => Ok(()),
    }
}

struct Read<'a> {
    fields: Fields<'a>,
    out: Map<String, Value>,
}

impl<'a> Read<'a> {
    fn new(raw: &'a Value) -> Result<Read<'a>> {
        if !raw.is_object() {
            return Err(invalid(format!("Invalid input: expected object, received {}", received(Some(raw)))));
        }
        Ok(Read { fields: Fields::new(Some(raw)), out: Map::new() })
    }

    fn text(&mut self, key: &str, trim: bool, max: usize, optional: bool) -> &mut Self {
        if let Some(value) = self.fields.text(key, trim, 1, max, optional) {
            self.out.insert(key.into(), json!(value));
        }
        self
    }

    fn id(&mut self, key: &str, optional: bool) -> &mut Self {
        self.text(key, true, 200, optional)
    }

    fn target(&mut self) -> &mut Self {
        match self.fields.raw("target") {
            None => self.fields.issues.push(json!({ "message": "Invalid input: expected object, received undefined" })),
            Some(raw) => {
                if self.fields.contract::<autopilot_contracts::voice::VoiceTarget>("target").is_some() {
                    self.out.insert("target".into(), raw.clone());
                }
            }
        }
        self
    }

    fn confirmation_key(&mut self) -> &mut Self {
        self.text("confirmationKey", false, 200, true)
    }

    fn done(self) -> Result<Map<String, Value>> {
        first_issue(self.fields)?;
        Ok(self.out)
    }
}

/// `INPUTS[tool].safeParse(raw)`.
fn parse_input(tool: &str, raw: &Value) -> Result<Map<String, Value>> {
    let mut read = Read::new(raw)?;
    match tool {
        "status" => {
            read.id("projectId", true).id("taskId", true).id("workstreamId", true).text("query", true, 300, true);
        }
        "pending" => {
            read.id("projectId", true);
        }
        "show" => {
            read.target().text("reason", true, 500, false);
        }
        "instruct_pm" => {
            read.id("projectId", false).text("text", true, 20000, false);
        }
        "ask_pm" => {
            read.id("projectId", false).text("question", true, 20000, false);
        }
        "start_work" => {
            read.id("projectId", false).id("taskId", false).id("repoId", true).text("objective", true, 30000, true).confirmation_key();
        }
        "stop_work" => {
            read.id("workstreamId", true).id("runId", true).confirmation_key();
            let input = read.done()?;
            if !input.contains_key("workstreamId") && !input.contains_key("runId") {
                return Err(invalid("Name the workstream or the run to stop"));
            }
            return Ok(input);
        }
        "decide" => {
            read.target();
            match read.fields.raw("decision") {
                Some(Value::String(decision)) if decision == "approve" || decision == "reject" => {
                    read.out.insert("decision".into(), json!(decision));
                }
                _ => read.fields.issues.push(json!({ "message": "Invalid option: expected one of \"approve\"|\"reject\"" })),
            }
            if let Some(confirmation) = read.fields.text("confirmation", true, 0, 500, true) {
                read.out.insert("confirmation".into(), json!(confirmation));
            }
            read.confirmation_key();
        }
        _ => {}
    }
    read.done()
}

/* The tool route */

/// `authorize`: the running voice or Head of Product turn a token belongs to.
async fn authorize(db: &PgPool, token: &str) -> Result<ToolTurn> {
    let row: Option<(String, String)> = if token.is_empty() {
        None
    } else {
        sqlx::query_as("select id, chat_id from chat_turns where token = $1 and status = 'running' and expires_at > now() and surface = 'supervisor'")
            .bind(token)
            .fetch_optional(db)
            .await?
    };
    match row {
        Some((id, chat_id)) if supervisor_chat_tools(&chat_id).is_some() => Ok(ToolTurn { id, chat_id, request: String::new(), draft: None }),
        _ => Err(anyhow::anyhow!("Invalid or expired voice tool token")),
    }
}

/// `POST /api/voice/tools/:key`: one granted tool of the running turn the token belongs to.
pub async fn tool(hub: &WorkerHub, token: &str, key: &str, body: &Value) -> Result<Value> {
    let mut turn = authorize(hub.db(), token).await?;
    let (_, tools) = supervisor_chat_tools(&turn.chat_id).unwrap_or(("", &[]));
    if !tools.contains(&key) {
        return Err(refused(StatusCode::NOT_FOUND, format!("Unknown voice tool {key}")));
    }
    let body = if body.is_null() { json!({}) } else { body.clone() };
    if !body.is_object() {
        let issue = json!({ "expected": "object", "code": "invalid_type", "path": [], "message": format!("Invalid input: expected object, received {}", received(Some(&body))) });
        return Err(tool_input::zod_error(vec![issue]));
    }
    let raw = body.get("input").cloned().unwrap_or_else(|| json!({}));
    let result = run(hub, key, &mut turn, &raw).await?;
    Ok(json!({ "ok": true, "result": result }))
}

/// One tool call, for the agent's turn or a fast tier's draft: the input is checked, then the handler runs.
async fn run(hub: &WorkerHub, tool: &str, turn: &mut ToolTurn, raw: &Value) -> Result<Value> {
    let input = parse_input(tool, raw)?;
    match tool {
        "status" => status(hub.db(), &input).await,
        "pending" => {
            let items = list_voice_pending(hub.db(), input.get("projectId").and_then(Value::as_str)).await?;
            Ok(json!({ "count": items.len(), "items": items.iter().map(|item| item.json()).collect::<Vec<_>>() }))
        }
        "show" => show(hub.db(), turn, &input["target"], &text(&Value::Object(input.clone()), "reason")).await,
        "instruct_pm" => instruct_pm(hub, turn, &text(&Value::Object(input.clone()), "projectId"), &text(&Value::Object(input.clone()), "text")).await,
        "ask_pm" => ask_pm(hub, turn, &input).await,
        "start_work" => start_work(hub, turn, input).await,
        "stop_work" => stop_work(hub, turn, input).await,
        "decide" => decide(hub, turn, input).await,
        other => Err(refused(StatusCode::NOT_FOUND, format!("Unknown voice tool {other}"))),
    }
}

/// A handler's addition to the chat: appended now on the agent's turn, kept for the write on a draft.
async fn emit(db: &PgPool, turn: &mut ToolTurn, kind: &str, payload: Value) -> Result<()> {
    if let Some(draft) = turn.draft.as_mut() {
        draft.events.push((kind.to_string(), payload));
        return Ok(());
    }
    let mut tx = db.begin().await?;
    store::append_chat(&mut tx, ChatSurface::Supervisor, &turn.chat_id, Some(&turn.id), kind, payload.as_object().unwrap_or(&Map::new()), "local-user").await?;
    tx.commit().await?;
    Ok(())
}

fn task_view(task: &Value) -> Value {
    json!({
        "taskId": task["id"], "identifier": task["externalIdentifier"], "title": task["title"], "status": task["status"], "ticketKind": task["kind"],
        "target": { "kind": "task", "projectId": task["projectId"], "taskId": task["id"] },
    })
}

fn workstream_view(workstream: &Value) -> Value {
    let run = workstream.get("latestRun").filter(|run| run.is_object()).map(|run| json!({ "runId": run["id"], "status": run["status"] })).unwrap_or(Value::Null);
    json!({
        "workstreamId": workstream["id"], "title": workstream["title"], "status": workstream["status"],
        "taskId": workstream.get("projectTaskId").cloned().unwrap_or(Value::Null), "run": run,
        "needsYou": workstream["attentions"].as_array().into_iter().flatten().map(|item| item["title"].clone()).collect::<Vec<_>>(),
        "target": { "kind": "workstream", "projectId": workstream["projectId"], "workstreamId": workstream["id"] },
    })
}

fn project_view(project: &Value) -> Value {
    let unresolved: Vec<Value> =
        project["reports"].as_array().into_iter().flatten().filter(|entry| entry["unresolved"] == json!(true)).map(|entry| entry["report"]["text"].clone()).collect();
    let initiatives: Vec<Value> = project["initiatives"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|initiative| json!({ "title": initiative["title"], "status": initiative["statusLabel"], "headline": initiative["headline"] }))
        .collect();
    json!({
        "projectId": project["id"], "name": project["name"], "stage": project["stage"], "conditions": project["conditions"],
        "activeWork": project["activeWork"], "coverage": project["coverage"], "unresolved": unresolved, "initiatives": initiatives,
        "target": { "kind": "project", "projectId": project["id"] },
    })
}

fn merged(base: Value, extra: Value) -> Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    out.extend(extra.as_object().cloned().unwrap_or_default());
    Value::Object(out)
}

/// `status`: the portfolio, one project, a ticket, a workstream, or what a reference names.
async fn status(db: &PgPool, input: &Map<String, Value>) -> Result<Value> {
    let overview = supervisor::overview(db).await?;
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let projects = overview["projects"].as_array().cloned().unwrap_or_default();
    if field("projectId").is_none() && field("taskId").is_none() && field("workstreamId").is_none() && field("query").is_none() {
        return Ok(json!({ "readAt": overview["readAt"], "attentionCount": overview["attentionCount"], "projects": projects.iter().map(project_view).collect::<Vec<_>>() }));
    }
    let scope: Vec<Value> = match field("projectId") {
        Some(id) => projects.into_iter().filter(|project| project["id"].as_str() == Some(id)).collect(),
        None => projects,
    };
    if field("projectId").is_some() && scope.is_empty() {
        return Err(refused(StatusCode::NOT_FOUND, "Project not found"));
    }
    let project_ids: Vec<String> = scope.iter().filter_map(|project| project["id"].as_str().map(str::to_string)).collect();
    let tasks = if project_ids.is_empty() { Vec::new() } else { project_tasks::list_project_task_views(db, &project_ids).await? };
    let workstreams: Vec<Value> =
        views::list_workstream_views(db, false, supervisor::SUPERVISOR_PROFILE).await?.into_iter().filter(|workstream| workstream["projectId"].as_str().is_some_and(|id| project_ids.iter().any(|known| known == id))).collect();
    let name = |project_id: &Value| scope.iter().find(|project| project["id"] == *project_id).map_or_else(|| json!(""), |project| project["name"].clone());

    if let Some(wanted) = field("workstreamId") {
        let Some(workstream) = workstreams.iter().find(|candidate| candidate["id"].as_str() == Some(wanted)) else {
            return Err(refused(StatusCode::NOT_FOUND, "Workstream not found"));
        };
        let objective = js::slice(&text(workstream, "objective"), 0, 2000);
        return Ok(json!({ "workstream": merged(workstream_view(workstream), json!({ "projectName": name(&workstream["projectId"]), "objective": objective })) }));
    }
    if let Some(wanted) = field("taskId") {
        let lower = wanted.to_lowercase();
        let task = tasks
            .iter()
            .find(|candidate| candidate["id"].as_str() == Some(wanted))
            .or_else(|| tasks.iter().find(|candidate| candidate["externalIdentifier"].as_str().is_some_and(|identifier| identifier.to_lowercase() == lower)));
        let Some(task) = task else { return Err(refused(StatusCode::NOT_FOUND, "Ticket not found")) };
        let related: Vec<Value> = workstreams.iter().filter(|workstream| workstream["projectTaskId"] == task["id"]).map(workstream_view).collect();
        return Ok(json!({ "task": merged(task_view(task), json!({ "projectName": name(&task["projectId"]) })), "workstreams": related }));
    }
    if let Some(query) = field("query") {
        let mut candidates: Vec<(f64, Value)> = Vec::new();
        for project in &scope {
            let title = text(project, "name");
            let entry = merged(json!({ "kind": "project", "title": title, "projectName": title }), project_view(project));
            candidates.push((voice_match_score(query, None, &title), entry));
        }
        for task in &tasks {
            let score = voice_match_score(query, task["externalIdentifier"].as_str(), &text(task, "title"));
            candidates.push((score, merged(json!({ "kind": "task", "projectName": name(&task["projectId"]) }), task_view(task))));
        }
        for workstream in &workstreams {
            let score = voice_match_score(query, None, &text(workstream, "title"));
            candidates.push((score, merged(json!({ "kind": "workstream", "projectName": name(&workstream["projectId"]) }), workstream_view(workstream))));
        }
        let mut candidates: Vec<(f64, Value)> = candidates.into_iter().filter(|(score, _)| *score >= 0.5).collect();
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let exact: Vec<&(f64, Value)> = candidates.iter().filter(|(score, _)| *score == 1.0).collect();
        let chosen: Vec<&(f64, Value)> = if exact.is_empty() { candidates.iter().collect() } else { exact };
        let listed: Vec<Value> = chosen.into_iter().take(8).map(|(score, entry)| merged(json!({ "score": score }), entry.clone())).collect();
        return Ok(json!({ "query": query, "candidates": listed }));
    }
    Ok(json!({
        "project": project_view(&scope[0]),
        "tasks": tasks.iter().filter(|task| !js::truthy(task.get("ignored"))).take(200).map(task_view).collect::<Vec<_>>(),
        "workstreams": workstreams.iter().take(100).map(workstream_view).collect::<Vec<_>>(),
    }))
}

/// `show`: point the app at a target.
async fn show(db: &PgPool, turn: &mut ToolTurn, target: &Value, reason: &str) -> Result<Value> {
    let target = resolve_voice_target(db, target).await?;
    emit(db, turn, "ui.focus", json!({ "target": target, "reason": reason })).await?;
    Ok(json!({ "shown": true, "target": target }))
}

fn keyed(prefix: &str, project_id: &str, text: &str) -> String {
    format!("{prefix}:{}", js::slice(&sha_hex(&format!("{project_id}\n{text}")), 0, 16))
}

fn request_of(turn: &ToolTurn) -> &str {
    if turn.request.is_empty() { &turn.id } else { &turn.request }
}

/// `instructPm`: an instruction queued for one project's PM, under a key stable for this turn and instruction.
async fn instruct_pm(hub: &WorkerHub, turn: &mut ToolTurn, project_id: &str, said: &str) -> Result<Value> {
    let request_key = keyed(&format!("voice:{}", request_of(turn)), project_id, said);
    let delegated = supervisor_turns::delegate(hub, project_id, said, &request_key, None, None).await?;
    if !js::truthy(delegated.result.get("duplicate")) {
        emit(hub.db(), turn, "supervisor.delegated", delegated.payload.clone()).await?;
    }
    let mut queued = json!({
        "status": "queued", "projectName": delegated.project_name, "conversationId": delegated.payload["conversationId"],
        "note": "Queued for the project manager. That is a receipt, not a completed outcome.",
        "target": { "kind": "project", "projectId": project_id },
    });
    if let Some(turn) = delegated.payload.get("turnId") {
        queued["turnId"] = turn.clone();
    }
    Ok(queued)
}

/// `askPm`: a question for one project's PM in the thread between the Head of Product and that PM.
async fn ask_pm(hub: &WorkerHub, turn: &mut ToolTurn, input: &Map<String, Value>) -> Result<Value> {
    let project_id = input["projectId"].as_str().unwrap_or_default();
    let question = input["question"].as_str().unwrap_or_default();
    let overview = supervisor::overview(hub.db()).await?;
    let Some(project) = overview["projects"].as_array().into_iter().flatten().find(|project| project["id"].as_str() == Some(project_id)) else {
        return Err(refused(StatusCode::NOT_FOUND, "Project is no longer available"));
    };
    let project_name = text(project, "name");
    let request_key = keyed(request_of(turn), project_id, question);
    let asker = Asker { kind: "head_of_product", surface: ChatSurface::Supervisor, chat_id: turn.chat_id.clone(), name: HEAD_OF_PRODUCT_NAME.into() };
    let answerer = Answerer { kind: "pm", id: project_id.to_string(), name: agent_threads::pm_name(&project_name) };
    let asked = agent_threads::ask(hub, project_id, &asker, &answerer, question, &request_key, Some(&turn.id)).await?;
    Ok(merged(
        asked,
        json!({
            "projectName": project_name,
            "note": "Asked. The PM's reply comes back to you in a later turn, which starts by itself; end this turn and tell the user what you asked.",
            "target": { "kind": "project", "projectId": project_id },
        }),
    ))
}

async fn start_work(hub: &WorkerHub, turn: &mut ToolTurn, input: Map<String, Value>) -> Result<Value> {
    let db = hub.db();
    let project_id = input["projectId"].as_str().unwrap_or_default().to_string();
    let project: Option<String> = sqlx::query_scalar("select name from projects where id=$1").bind(&project_id).fetch_optional(db).await?;
    let Some(project_name) = project else { return Err(refused(StatusCode::NOT_FOUND, "Project not found")) };
    let Some(task) = project_tasks::find_project_task_row(db, &project_id, input["taskId"].as_str().unwrap_or_default()).await? else {
        return Err(refused(StatusCode::NOT_FOUND, "Ticket not found in this project"));
    };
    let task_id = js::to_string(task.get("id")).unwrap_or_default();
    let design = js::to_string(task.get("kind")).as_deref() == Some("design");
    let repo_id = if design {
        None
    } else {
        match planning_actions::repo_choice(db, &project_id, input.get("repoId").and_then(Value::as_str)).await? {
            RepoChoice::Chosen(repo) => repo,
            RepoChoice::Ambiguous(repos) | RepoChoice::Unknown(repos) => {
                let names: Vec<&str> = repos.iter().map(|(_, name)| name.as_str()).collect();
                return Ok(json!({
                    "status": "choose_repository",
                    "say": format!("{project_name} has {} repositories. Which one is this work for: {}?", repos.len(), names.join(", ")),
                    "repositories": repos.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
                }));
            }
        }
    };
    let settings = planning_actions::settings(db, &project_id).await?;
    let gated = !design && board_start_requires_approval(settings.autonomy.as_str());
    let objective = input.get("objective").and_then(Value::as_str).map(str::to_string);
    let action = json!({ "tool": "start_work", "projectId": project_id, "taskId": task_id, "repoId": repo_id, "objective": objective });
    let say = format!(
        "Start {} {} in {project_name}?{}",
        if design { "the design for" } else { "work on" },
        spoken_ticket(task.get("external_identifier"), task.get("title")),
        if gated { " This project asks for approval before a worker starts, so it will then wait for that approval." } else { "" }
    );
    if let Some(waiting) = confirm(db, turn, &input, &action, &say).await? {
        return Ok(waiting);
    }
    let planning = Planning::new(hub)?;
    let overrides = Overrides { repo_id, objective, ..Overrides::default() };
    let outcome = match board_start::start_project_task(&planning.reach, &task_id, "voice", "voice", overrides).await? {
        Ok(result) => result,
        Err(error) => return Err(invalid(if error.is_empty() { "The ticket could not be started.".to_string() } else { error })),
    };
    let workstream_id = outcome.get("workstreamId").and_then(Value::as_str);
    let approval_id = outcome.get("approvalId").and_then(Value::as_str);
    let target = match (workstream_id, approval_id) {
        (Some(workstream), Some(approval)) => json!({ "kind": "approval", "projectId": project_id, "workstreamId": workstream, "approvalId": approval }),
        (Some(workstream), None) => json!({ "kind": "workstream", "projectId": project_id, "workstreamId": workstream }),
        _ => json!({ "kind": if design { "design" } else { "task" }, "projectId": project_id, "taskId": task_id }),
    };
    Ok(merged(merged(json!({ "status": "done" }), outcome), json!({ "target": target })))
}

/// What a command run through the command path answered, or its refusal as a `ChatError`.
fn command_result(answer: Value, fallback: &str) -> Result<Value> {
    if answer["ok"] == json!(true) {
        return Ok(answer.get("result").cloned().unwrap_or_else(|| json!({})));
    }
    let error = answer["error"].as_str().filter(|error| !error.is_empty()).unwrap_or(fallback);
    Err(invalid(error))
}

async fn stop_work(hub: &WorkerHub, turn: &mut ToolTurn, input: Map<String, Value>) -> Result<Value> {
    let db = hub.db();
    let run: Option<(String, String, String, String, String)> = sqlx::query_as(&format!(
        "select r.id,r.workstream_id,w.title,w.project_id,p.name as project_name
           from runs r join workstreams w on w.id=r.workstream_id join projects p on p.id=w.project_id
          where r.status in {STOPPABLE} and ($1::text is null or r.id=$1) and ($2::text is null or w.id=$2)
          order by r.created_at desc limit 1"
    ))
    .bind(input.get("runId").and_then(Value::as_str))
    .bind(input.get("workstreamId").and_then(Value::as_str))
    .fetch_optional(db)
    .await?;
    let Some((run_id, workstream_id, title, project_id, project_name)) = run else {
        return Ok(json!({ "status": "nothing_to_stop", "say": "Nothing is running there right now." }));
    };
    let action = json!({ "tool": "stop_work", "runId": run_id });
    if let Some(waiting) = confirm(db, turn, &input, &action, &format!("Stop the running work on workstream \"{title}\" in {project_name}?")).await? {
        return Ok(waiting);
    }
    let planning = Planning::new(hub)?;
    command_result(board_start::execute_command(&planning.reach, "run.cancel", json!({ "runId": run_id }), "voice").await?, "The run could not be stopped.")?;
    Ok(json!({ "status": "done", "stopped": true, "runId": run_id, "target": { "kind": "workstream", "projectId": project_id, "workstreamId": workstream_id } }))
}

async fn decide(hub: &WorkerHub, turn: &mut ToolTurn, input: Map<String, Value>) -> Result<Value> {
    let db = hub.db();
    let target = resolve_voice_target(db, &input["target"]).await?;
    let kind = text(&target, "kind");
    if kind != "approval" && kind != "decision" {
        return Err(invalid("Only a pending decision or approval can be decided by voice."));
    }
    let id = if kind == "approval" { text(&target, "approvalId") } else { text(&target, "actionId") };
    let table = if kind == "approval" { "approvals" } else { "planning_actions" };
    let row: Option<Option<String>> = sqlx::query_scalar(&format!("select status from {table} where id=$1")).bind(&id).fetch_optional(db).await?;
    if row.flatten().as_deref() != Some("pending") {
        return Err(refused(StatusCode::CONFLICT, "This is no longer waiting for a decision."));
    }
    let decision = input["decision"].as_str().unwrap_or_default().to_string();
    let approve = decision == "approve";
    let action = json!({ "tool": "decide", "kind": kind, "id": id, "decision": decision });
    let say = format!("{} {} it?", describe_voice_target(db, &target).await?, if approve { "Approve" } else { "Reject" });
    if let Some(waiting) = confirm(db, turn, &input, &action, &say).await? {
        return Ok(waiting);
    }
    let planning = Planning::new(hub)?;
    if kind == "approval" {
        let confirmation = input.get("confirmation").and_then(Value::as_str).filter(|said| !said.is_empty());
        let note = format!("{} by voice{}", if approve { "Approved" } else { "Denied" }, confirmation.map(|said| format!(": \"{said}\"")).unwrap_or_default());
        let payload = json!({ "approvalId": id, "decision": if approve { "approved" } else { "denied" }, "note": note });
        let resolved = command_result(board_start::execute_command(&planning.reach, "approval.resolve", payload, "voice").await?, "The approval could not be resolved.")?;
        return Ok(merged(json!({ "status": "done", "decision": decision, "target": target }), resolved));
    }
    let outcome = if approve { planning_actions::apply_action(&planning, &id).await? } else { planning_actions::dismiss(&planning, &id).await? };
    Ok(json!({ "status": "done", "decision": decision, "target": target, "outcome": outcome }))
}

/* The spoken-confirmation gate */

/// `confirm`: without a key it issues one and the caller performs nothing.
/// With one it answers `None` (go ahead) only when the key was issued for
/// exactly this action in an earlier voice turn, is unused and unexpired, and
/// the user has spoken since; a system notice is not an answer.
async fn confirm(db: &PgPool, turn: &mut ToolTurn, input: &Map<String, Value>, action: &Value, say: &str) -> Result<Option<Value>> {
    let mut entries: Vec<(String, Value)> = action.as_object().into_iter().flatten().map(|(key, value)| (key.clone(), value.clone())).collect();
    entries.sort_by(|a, b| js::locale_compare(&a.0, &b.0));
    let fingerprint = sha_hex(&js::stringify(&Value::Array(entries.into_iter().map(|(key, value)| json!([key, value])).collect())));
    let mut call = input.clone();
    let key = call.remove("confirmationKey").and_then(|key| key.as_str().map(str::to_string));
    let Some(key) = key else {
        let newest: i64 = sqlx::query_scalar("select coalesce(max(seq),0)::bigint from events where chat_surface='supervisor' and chat_id=$1").bind(VOICE_CHAT_ID).fetch_one(db).await?;
        let mut secret = [0u8; 16];
        getrandom::getrandom(&mut secret)?;
        let issued = json!({
            "key": secret.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
            "fingerprint": fingerprint, "afterSeq": newest, "issuedAt": js::now_iso(), "used": false,
            "tool": action["tool"], "input": call,
        });
        let key = issued["key"].clone();
        match turn.draft.as_mut() {
            Some(draft) => draft.confirmations.push(issued),
            None => {
                sqlx::query("update chat_turns set data=jsonb_set(data,'{confirmations}',coalesce(data->'confirmations','[]'::jsonb)||$2::jsonb) where id=$1")
                    .bind(&turn.id)
                    .bind(json!([issued]))
                    .execute(db)
                    .await?;
            }
        }
        return Ok(Some(json!({ "status": "confirm", "say": say, "confirmationKey": key })));
    };
    let refuse = |why: &str| refused(StatusCode::CONFLICT, format!("{NOT_CONFIRMED}: {why}"));
    let mut tx = db.begin().await?;
    let issuer = issuer(&mut tx, &key).await?;
    let issued = issuer.as_ref().and_then(|(_, confirmations)| confirmations.iter().find(|entry| entry["key"].as_str() == Some(key.as_str())).cloned());
    let (Some((issuer_id, confirmations)), Some(issued)) = (issuer, issued) else { return Err(refuse("unknown confirmation key. Ask the user again.")) };
    if issued["fingerprint"].as_str() != Some(fingerprint.as_str()) {
        return Err(refuse("this key was issued for a different action. Call again without a key and ask the user about this one."));
    }
    if issued["used"] == json!(true) {
        return Err(refuse("this key was already used."));
    }
    if expired(&issued) {
        return Err(refuse("the confirmation expired. Call again without a key and ask the user again."));
    }
    if issuer_id == turn.id {
        return Err(refuse("the user has to answer first. Say the question and end your turn."));
    }
    // A draft is the answer to the user's own message, which is written with it.
    if turn.draft.is_none() {
        let answered: Option<i64> = sqlx::query_scalar(
            "select seq from events where chat_surface='supervisor' and chat_id=$1 and type='user.message' and seq>$2
               and coalesce(payload->>'origin','user')<>'system' limit 1",
        )
        .bind(VOICE_CHAT_ID)
        .bind(issued["afterSeq"].as_i64().unwrap_or(0))
        .fetch_optional(&mut *tx)
        .await?;
        if answered.is_none() {
            return Err(refuse("the user has not answered yet; a system notice is not an answer."));
        }
    }
    mark_used(&mut tx, &issuer_id, &confirmations, &key).await?;
    tx.commit().await?;
    Ok(None)
}

/// How long ago a key was issued; NaN when its time does not parse, which passes neither check, as in TypeScript.
fn age(issued: &Value) -> f64 {
    js::now_ms() - issued["issuedAt"].as_str().and_then(js::parse_date_ms).unwrap_or(f64::NAN)
}

fn expired(issued: &Value) -> bool {
    age(issued) > CONFIRMATION_TTL_MS
}

/// `issuer`: the voice turn that issued a key, locked, with every confirmation it holds.
async fn issuer(tx: &mut PgConnection, key: &str) -> Result<Option<(String, Vec<Value>)>> {
    let row: Option<(String, Option<Value>)> = sqlx::query_as("select id,data from chat_turns where surface='supervisor' and chat_id=$1 and data->'confirmations' @> $2::jsonb for update")
        .bind(VOICE_CHAT_ID)
        .bind(json!([{ "key": key }]))
        .fetch_optional(&mut *tx)
        .await?;
    Ok(row.map(|(id, data)| {
        let data = data.map(|data| stored_json(&data)).unwrap_or(Value::Null);
        (id, data["confirmations"].as_array().cloned().unwrap_or_default())
    }))
}

async fn mark_used(tx: &mut PgConnection, issuer_id: &str, confirmations: &[Value], key: &str) -> Result<()> {
    let marked: Vec<Value> = confirmations
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            if entry["key"].as_str() == Some(key) {
                entry["used"] = json!(true);
            }
            entry
        })
        .collect();
    sqlx::query("update chat_turns set data=jsonb_set(data,'{confirmations}',$2::jsonb) where id=$1").bind(issuer_id).bind(Value::Array(marked)).execute(&mut *tx).await?;
    Ok(())
}

/* The fast tiers */

/// What the fast tiers made of a message: a whole turn they wrote, or why the agent must answer.
pub enum FastAnswer {
    Answered(Value),
    Escalated(Map<String, Value>),
}

/// The reply a fast tier chose, before the turn is written.
struct Reply {
    tier: u8,
    intent: String,
    confidence: Option<f64>,
    jev: Option<Value>,
    say: String,
    error: Option<String>,
}

fn elapsed(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

fn escalate(started: Instant, reason: &str, jev: Option<Value>, hint: Vec<Value>) -> FastAnswer {
    let mut escalated = Map::new();
    escalated.insert("tier".into(), json!(2));
    escalated.insert("intent".into(), json!("agent"));
    escalated.insert("escalated".into(), json!(reason));
    let mut timings = json!({ "fast": elapsed(started) });
    if let Some(jev) = jev {
        timings["jev"] = jev["ms"].clone();
        escalated.insert("jev".into(), jev);
    }
    if !hint.is_empty() {
        escalated.insert("hint".into(), Value::Array(hint));
    }
    escalated.insert("timings".into(), timings);
    FastAnswer::Escalated(escalated)
}

/// `VoiceService.answer`: tier 0 answers a pending confirmation without a
/// model; tier 1 lets Jev choose one offered action. Either writes the whole
/// turn; otherwise the agent's turn data says why, and what the message names.
pub async fn answer(hub: &WorkerHub, input: &Outgoing) -> Result<FastAnswer> {
    let started = Instant::now();
    let db = hub.db();
    let voice = input.voice.clone().unwrap_or_else(|| json!({ "origin": "user" }));
    if voice["origin"] == "system" {
        return Ok(escalate(started, "system_notice", None, Vec::new()));
    }
    let projects: Vec<(String, String)> = sqlx::query_as("select id,name from projects where owner_profile_id=$1 order by sort_order,name,id")
        .bind(supervisor::SUPERVISOR_PROFILE)
        .fetch_all(db)
        .await?;
    let request = input.request_key.clone().unwrap_or_default();
    let mut turn = ToolTurn { id: new_id("sturn"), chat_id: VOICE_CHAT_ID.into(), request, draft: Some(Draft::default()) };
    let scene = VoiceScene::new(db, &input.text, voice.get("view").cloned(), projects);

    if let Some(confirmation) = voice_confirmation_reply(&input.text) {
        if let Some(waiting) = waiting_confirmation(db).await? {
            let tool = text(&waiting, "tool");
            let intent = format!("confirm:{confirmation}:{tool}");
            let (say, error) = if confirmation == "yes" {
                attempt(Box::pin(confirmed(hub, &mut turn, &waiting, &input.text)).await)?
            } else {
                (declined(db, &waiting).await?, None)
            };
            let reply = Reply { tier: 0, intent, confidence: None, jev: None, say, error };
            return record(db, &turn, input, &scene.projects, reply, started).await.map(FastAnswer::Answered);
        }
    }

    let items = scene.items().await?;
    let Some(credential) = jev_routing::load_jev_credential(db, "").await else {
        return Ok(escalate(started, "no_key", None, voice_hint(&voice_candidates(&input.text, items))));
    };
    let offered = voice_options(&scene, items, scene.pending().await?, scene.overview().await?, scene.screens().await?);
    let hint = voice_hint(&offered.candidates);
    let asked = Instant::now();
    let chosen = jev_routing::choose_voice_intent_with_jev(Some(&credential), &input.text, &offered.state, &offered.options).await;
    let mut jev = json!({ "ms": elapsed(asked) });
    let (choice, confidence) = match chosen {
        JevVoiceIntent::Chosen { choice, confidence, offered, trimmed } => {
            jev["offered"] = json!(offered);
            jev["trimmed"] = json!(trimmed);
            jev["choice"] = json!(choice);
            jev["confidence"] = json!(confidence);
            (choice, confidence)
        }
        JevVoiceIntent::Failed { failure, offered, trimmed } => {
            if let Some(offered) = offered {
                jev["offered"] = json!(offered);
            }
            if let Some(trimmed) = trimmed {
                jev["trimmed"] = json!(trimmed);
            }
            jev["code"] = json!(failure.code);
            return Ok(escalate(started, "jev_failed", Some(jev), hint));
        }
    };
    if choice == JEV_VOICE_ESCALATE {
        return Ok(escalate(started, "escalate", Some(jev), hint));
    }
    let threshold = jev_routing::resolve_jev_voice_min_confidence();
    let action = offered.actions.get(&choice).cloned();
    let (Some(action), Some(confidence)) = (action, confidence.filter(|confidence| *confidence >= threshold)) else {
        jev["threshold"] = json!(threshold);
        return Ok(escalate(started, "low_confidence", Some(jev), hint));
    };
    let (say, error) = attempt(perform(hub, &action, &mut turn, &scene).await)?;
    let reply = Reply { tier: 1, intent: choice, confidence: Some(confidence), jev: Some(jev), say, error };
    record(db, &turn, input, &scene.projects, reply, started).await.map(FastAnswer::Answered)
}

/// `attempt`: a refusal a handler raises is the reply; anything else is a failure of the request.
fn attempt(done: Result<String>) -> Result<(String, Option<String>)> {
    match done {
        Ok(say) => Ok((say, None)),
        Err(err) => {
            let Some(refusal) = err.downcast_ref::<ChatError>() else { return Err(err) };
            let message = refusal.message.clone();
            let say = if message.starts_with(NOT_CONFIRMED) { "I could not confirm that. Please ask me again.".to_string() } else { message.clone() };
            Ok((say, Some(message)))
        }
    }
}

/// `perform`: carry out what a fast tier chose and return the sentence to speak.
async fn perform(hub: &WorkerHub, action: &VoiceAction, turn: &mut ToolTurn, scene: &VoiceScene<'_>) -> Result<String> {
    let db = hub.db();
    match action {
        VoiceAction::Show { target, reason } => {
            let shown = show(db, turn, target, reason).await?;
            let target = &shown["target"];
            if target["kind"] == "view" {
                return Ok(spoken_screen(scene.screens().await?, target));
            }
            Ok(spoken_show(target, &describe_voice_target(db, target).await?))
        }
        VoiceAction::Pending => {
            let items = scene.pending().await?;
            show(db, turn, &json!({ "kind": "needs-you" }), "What needs you").await?;
            Ok(spoken_pending(items))
        }
        VoiceAction::Status(item) => {
            let shown = show(db, turn, &voice_item_target(item), "What you asked about").await?;
            if item.kind == "project" {
                if let Some(project) = scene.overview().await?["projects"].as_array().into_iter().flatten().find(|project| project["id"].as_str() == Some(item.id.as_str())) {
                    return Ok(spoken_project_status(project));
                }
            }
            describe_voice_target(db, &shown["target"]).await
        }
        VoiceAction::InstructPm { project_id } => {
            let sent = instruct_pm(hub, turn, project_id, &scene.text).await?;
            Ok(format!("Sent to the project manager of {}: {}. It is queued, not done yet.", text(&sent, "projectName"), clip(Some(&json!(scene.text)), 140)))
        }
        VoiceAction::Tool { tool, input } => {
            let result = run(hub, tool, turn, input).await?;
            match result.get("say").and_then(Value::as_str).filter(|say| !say.is_empty()) {
                Some(say) => Ok(say.to_string()),
                None => Err(anyhow::anyhow!("voice.{tool} returned nothing to say")),
            }
        }
    }
}

/// The confirmation a bare "yes" or "no" answers: one the newest voice turn asked for, still open.
async fn waiting_confirmation(db: &PgPool) -> Result<Option<Value>> {
    let latest: Option<Option<Value>> =
        sqlx::query_scalar("select data from chat_turns where surface='supervisor' and chat_id=$1 order by created_at desc, id desc limit 1").bind(VOICE_CHAT_ID).fetch_optional(db).await?;
    let data = latest.flatten().map(|data| stored_json(&data)).unwrap_or(Value::Null);
    let open = data["confirmations"]
        .as_array()
        .into_iter()
        .flatten()
        .rfind(|entry| entry["used"] != json!(true) && js::truthy(entry.get("tool")) && js::truthy(entry.get("input")) && age(entry) <= CONFIRMATION_TTL_MS)
        .cloned();
    Ok(open)
}

/// The user said yes: run the call the key was issued for, through the same handler and gate as the agent's second call.
async fn confirmed(hub: &WorkerHub, turn: &mut ToolTurn, waiting: &Value, said: &str) -> Result<String> {
    let tool = text(waiting, "tool");
    let mut call = waiting["input"].as_object().cloned().unwrap_or_default();
    call.insert("confirmationKey".into(), waiting["key"].clone());
    if tool == "decide" {
        call.insert("confirmation".into(), json!(js::slice(said, 0, 500)));
    }
    let result = run(hub, &tool, turn, &Value::Object(call)).await?;
    if result["status"] != "done" {
        return Ok(result.get("say").and_then(Value::as_str).map_or_else(|| "That could not be done.".to_string(), str::to_string));
    }
    if let Some(target) = result.get("target").filter(|target| js::truthy(Some(target))) {
        show(hub.db(), turn, &target.clone(), "What you confirmed").await?;
    }
    Ok(match tool.as_str() {
        "stop_work" => "Stopped.".into(),
        "decide" if result["decision"] == "approve" => "Approved.".into(),
        "decide" => "Rejected.".into(),
        _ if js::truthy(result.get("approvalId")) => "Done. It now waits for approval before a worker starts.".into(),
        _ => "Started.".into(),
    })
}

async fn declined(db: &PgPool, waiting: &Value) -> Result<String> {
    let key = text(waiting, "key");
    let mut tx = db.begin().await?;
    if let Some((id, confirmations)) = issuer(&mut tx, &key).await? {
        mark_used(&mut tx, &id, &confirmations, &key).await?;
    }
    tx.commit().await?;
    Ok("Okay, I did not do that.".into())
}

/// `record`: a fast answer as one finished turn: the message, what the handlers added, then the reply.
async fn record(db: &PgPool, turn: &ToolTurn, input: &Outgoing, projects: &[(String, String)], reply: Reply, started: Instant) -> Result<Value> {
    let project_ids: Vec<&str> = projects.iter().map(|(id, _)| id.as_str()).collect();
    let voice = input.voice.clone().unwrap_or_else(|| json!({ "origin": "user" }));
    let draft = turn.draft.as_ref();
    let mut tx = db.begin().await?;
    // Entering as running makes the one-active-turn index refuse this answer while another voice turn holds the chat.
    let claimed: Option<String> = sqlx::query_scalar(
        "insert into chat_turns(id,surface,chat_id,request_key,status,adapter,model,started_at)
         values($1,'supervisor',$2,$3,'running','','',now()) on conflict do nothing returning id",
    )
    .bind(&turn.id)
    .bind(VOICE_CHAT_ID)
    .bind(&input.request_key)
    .fetch_optional(&mut *tx)
    .await?;
    if claimed.is_none() {
        return Err(refused(StatusCode::CONFLICT, "The voice agent is still responding. Wait or stop this turn before sending."));
    }
    let append = async |tx: &mut PgConnection, kind: &str, payload: Value| -> Result<i64> {
        store::append_chat(tx, ChatSurface::Supervisor, VOICE_CHAT_ID, Some(&turn.id), kind, payload.as_object().unwrap_or(&Map::new()), "local-user").await
    };
    append(&mut tx, "user.message", json!({ "text": input.text, "projectIds": project_ids, "origin": voice["origin"] })).await?;
    for (kind, payload) in draft.map(|draft| draft.events.as_slice()).unwrap_or_default() {
        append(&mut tx, kind, payload.clone()).await?;
    }
    let total = elapsed(started);
    let final_seq = append(&mut tx, "agent.message", json!({ "text": reply.say, "projectIds": project_ids, "final": true, "via": { "tier": reply.tier, "ms": total } })).await?;
    let mut data = json!({ "projectIds": project_ids, "voice": voice, "tier": reply.tier, "intent": reply.intent });
    if let Some(error) = &reply.error {
        data["error"] = json!(error);
    }
    if let Some(confidence) = reply.confidence {
        data["confidence"] = json!(confidence);
    }
    let mut timings = json!({ "total": total });
    if let Some(jev) = &reply.jev {
        timings["jev"] = jev["ms"].clone();
        data["jev"] = jev.clone();
    }
    data["timings"] = timings;
    let confirmations: Vec<Value> = draft
        .map(|draft| draft.confirmations.iter().map(|entry| merged(entry.clone(), json!({ "afterSeq": final_seq }))).collect())
        .unwrap_or_default();
    if !confirmations.is_empty() {
        data["confirmations"] = Value::Array(confirmations);
    }
    sqlx::query("update chat_turns set status='completed', summary=$2, data=$3::jsonb, finished_at=now() where id=$1")
        .bind(&turn.id)
        .bind(&reply.say)
        .bind(data)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(json!({ "turnId": turn.id }))
}

/* GET /api/voice/turns */

/// `turns`: how the newest voice messages were routed, newest first. Only
/// the listed fields leave the turn's data, so no confirmation key or token does.
pub async fn turns(db: &PgPool, limit: Option<&str>) -> Result<Value> {
    let number = limit.map_or(f64::NAN, js_string_to_number).trunc();
    let count = if number.is_nan() || number == 0.0 { 20.0 } else { number }.clamp(1.0, 100.0) as i64;
    type TurnRow = (String, String, Option<String>, String, String, Option<String>, Option<Value>, chrono::DateTime<chrono::Utc>, Option<chrono::DateTime<chrono::Utc>>, Option<String>);
    let rows: Vec<TurnRow> = sqlx::query_as(
        "select t.id,t.status,t.error,t.adapter,t.model,t.profile_id,t.data,t.created_at,t.finished_at,
            (select e.payload->>'text' from events e where e.turn_id=t.id and e.chat_surface='supervisor' and e.type='user.message' order by e.seq limit 1) as text
           from chat_turns t where t.surface='supervisor' and t.chat_id=$1 order by t.created_at desc, t.id desc limit $2",
    )
    .bind(VOICE_CHAT_ID)
    .bind(count)
    .fetch_all(db)
    .await?;
    let turns: Vec<Value> = rows
        .into_iter()
        .map(|(id, status, error, adapter, model, profile_id, data, created_at, finished_at, said)| {
            let data = data.map(|data| stored_json(&data)).filter(Value::is_object).unwrap_or_else(|| json!({}));
            let field = |key: &str| data.get(key).cloned().unwrap_or(Value::Null);
            let agent = data["tier"] == json!(2);
            json!({
                "id": id, "text": said.unwrap_or_default(), "origin": data.pointer("/voice/origin").cloned().unwrap_or_else(|| json!("user")), "status": status, "error": error,
                "tier": field("tier"), "intent": field("intent"), "confidence": field("confidence"), "jev": field("jev"),
                "escalated": field("escalated"), "route": if agent { voice_route(&data) } else { Value::Null }, "timings": field("timings"),
                "agent": if agent { json!({ "adapter": adapter, "model": model, "profileId": profile_id }) } else { Value::Null },
                "createdAt": crate::db::iso(created_at), "finishedAt": iso_opt(finished_at),
            })
        })
        .collect();
    Ok(json!({ "turns": turns }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_input_fails_with_its_first_issue() {
        let message = |tool: &str, raw: Value| parse_input(tool, &raw).err().map(|err| err.to_string());
        assert_eq!(message("stop_work", json!({})).as_deref(), Some("Name the workstream or the run to stop"));
        assert_eq!(message("instruct_pm", json!({ "text": "x" })).as_deref(), Some("Invalid input: expected string, received undefined"));
        assert_eq!(message("decide", json!({ "target": { "kind": "needs-you" }, "decision": "maybe" })).as_deref(), Some("Invalid option: expected one of \"approve\"|\"reject\""));
        assert_eq!(message("pending", json!("x")).as_deref(), Some("Invalid input: expected object, received string"));
        assert!(message("status", json!({ "query": " who " })).is_none());
    }

    #[test]
    fn a_key_is_stable_for_its_turn_and_text() {
        assert_eq!(keyed("voice:t1", "p1", "Ship it"), keyed("voice:t1", "p1", "Ship it"));
        assert_ne!(keyed("voice:t1", "p1", "Ship it"), keyed("voice:t1", "p2", "Ship it"));
        assert_eq!(js::length(keyed("t", "p", "x").strip_prefix("t:").unwrap()), 16);
    }
}
