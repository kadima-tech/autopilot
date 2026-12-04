//! The run-scoped agent tools: what a harness calls with the bearer token
//! minted for its lease. Port of `activeRunForToken`, `verifyRunToolAccess`
//! and the tool bodies of `CommandService` in `apps/api/src/domain/commands.ts`
//! (`workstreamStatusTool`, `switchRepoTool`, `recordPlaybookTool`,
//! `attachImage`, `reportImageUnavailable`, `accessTool`, `recordDiscoveryTool`,
//! `discoveryAccessStatus` and the `status` operation of `investigateTool`).
//! The TypeScript API keeps `activeRunForToken` for the tools still there
//! (the pull-request tools, the desktop and investigation tools with the
//! TypeScript hub) and `publishRunImage` for a reviewer's capture.

use std::path::Path;

use anyhow::Result;
use autopilot_contracts::attachments::MAX_RUN_IMAGES;
use autopilot_contracts::discovery::{discovery_waiting, DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION, DISCOVERY_RECORD_COMMAND};
use autopilot_contracts::investigate::investigation_declined_message;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::visual_evidence::MAX_CAPTURE_NOTE;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::node_row;
use crate::domain::{access_grants, attachments, discovery, project_playbook, repo_switch, tools, workstream_brief};
use crate::domain::store::append_workstream;
use crate::stream;

/// A refused tool call: `{ ok: false, error, needsYou? }`.
#[derive(Debug)]
pub struct Refusal {
    pub error: String,
    pub needs_you: Option<String>,
}

impl Refusal {
    pub fn new(error: impl Into<String>) -> Refusal {
        Refusal { error: error.into(), needs_you: None }
    }
    pub fn needs(error: impl Into<String>, needs_you: impl Into<String>) -> Refusal {
        Refusal { error: error.into(), needs_you: Some(needs_you.into()) }
    }
}

/// A tool's result fields, or why it was refused.
pub type ToolAnswer = std::result::Result<Value, Refusal>;

/// The answer a route sends: `{ ok: true, result }` or the refusal.
pub fn tool_body(answer: &ToolAnswer) -> Value {
    match answer {
        Ok(result) => json!({ "ok": true, "result": result }),
        Err(refusal) => {
            let mut body = json!({ "ok": false, "error": refusal.error });
            if let Some(needs_you) = &refusal.needs_you {
                body["needsYou"] = json!(needs_you);
            }
            body
        }
    }
}

/// `String(value ?? "")` of a row's or a body's field.
pub fn text_field(map: &Map<String, Value>, key: &str) -> String {
    js::to_string(map.get(key)).unwrap_or_default()
}

/// `String(value)`, which is `"undefined"` for a missing one.
pub fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        value => js::to_string(value).unwrap_or_default(),
    }
}

fn optional_text(map: &Map<String, Value>, key: &str) -> Option<String> {
    js::truthy(map.get(key)).then(|| text_field(map, key))
}

/// The active lease, run and workstream a token belongs to.
pub struct AgentRun {
    pub lease: Map<String, Value>,
    pub run: Map<String, Value>,
    pub ws: Map<String, Value>,
    pub workstream_id: String,
    pub run_id: String,
    pub task_id: Option<String>,
    pub project_id: String,
    pub runtime_id: Option<String>,
}

/// A harness is attached to the run and can still call run-scoped tools.
pub(crate) fn run_is_live(status: Option<&str>) -> bool {
    matches!(status, Some("leased" | "running"))
}

/// The run a tool token belongs to, or why it may not call tools.
pub async fn active_run_for_token(db: &PgPool, token: &str, finished_error: &str) -> sqlx::Result<std::result::Result<AgentRun, Refusal>> {
    let token = js::trim(token);
    if token.is_empty() {
        return Ok(Err(Refusal::new("Missing run token")));
    }
    let lease = sqlx::query(
        "select * from leases
          where tool_token = $1 and status = 'active' and expires_at > now()
          order by created_at desc limit 1",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    let Some(lease) = lease.map(|row| node_row(&row)) else { return Ok(Err(Refusal::new("This run token is invalid or expired"))) };
    let run = sqlx::query("select * from runs where id = $1").bind(text_field(&lease, "run_id")).fetch_optional(db).await?;
    let Some(run) = run.map(|row| node_row(&row)) else { return Ok(Err(Refusal::new("The run for this token no longer exists"))) };
    if !run_is_live(run.get("status").and_then(Value::as_str)) {
        return Ok(Err(Refusal::new(finished_error)));
    }
    let ws = sqlx::query("select * from workstreams where id = $1").bind(text_field(&run, "workstream_id")).fetch_optional(db).await?;
    let Some(ws) = ws.map(|row| node_row(&row)) else { return Ok(Err(Refusal::new("Unknown workstream"))) };
    Ok(Ok(AgentRun {
        workstream_id: text_field(&ws, "id"),
        run_id: text_field(&run, "id"),
        task_id: optional_text(&run, "task_id"),
        project_id: text_field(&ws, "project_id"),
        runtime_id: optional_text(&lease, "runtime_id"),
        lease,
        run,
        ws,
    }))
}

/// A tool call is allowed only while the shared library still grants it. A
/// lease from before the library has no pinned rows and keeps token-only access.
pub async fn verify_run_tool_access(db: &PgPool, lease_id: &str, tool_key: &str, project_id: &str) -> sqlx::Result<Option<Refusal>> {
    if !tools::lease_has_pinned_tools(db, lease_id).await? {
        return Ok(None);
    }
    Ok(tools::check_tool_access(db, lease_id, project_id, "engineering", tool_key).await?.map(Refusal::new))
}

/// The run behind a token that may use `tool_key`.
pub async fn tool_run(db: &PgPool, token: &str, finished_error: &str, tool_key: Option<&str>) -> sqlx::Result<std::result::Result<AgentRun, Refusal>> {
    let run = match active_run_for_token(db, token, finished_error).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if let Some(tool_key) = tool_key {
        if let Some(refusal) = verify_run_tool_access(db, &text_field(&run.lease, "id"), tool_key, &run.project_id).await? {
            return Ok(Err(refusal));
        }
    }
    Ok(Ok(run))
}

macro_rules! run_or_refuse {
    ($call:expr) => {
        match $call.await? {
            Ok(run) => run,
            Err(refusal) => return Ok(Err(refusal)),
        }
    };
}

/// `autopilot status`: the run's own workstream as the platform recorded it.
pub async fn workstream_status(db: &PgPool, token: &str) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished; it cannot read its state", Some("workstream.status")));
    let Some(state) = workstream_brief::load_workstream_state(db, &run.workstream_id, &run.run_id).await? else {
        return Ok(Err(Refusal::new("Unknown workstream")));
    };
    let lines = workstream_brief::workstream_state_lines(&state);
    Ok(Ok(json!({ "state": state, "lines": lines })))
}

/// `autopilot repo switch`: recorded on the run and applied when it ends,
/// so nothing from this checkout is pushed.
pub async fn switch_repo(db: &PgPool, token: &str, body: &Map<String, Value>) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished; it cannot switch repository", Some("repo.switch")));
    let repos = repo_switch::project_repos(db, &run.project_id).await?;
    let request = match repo_switch::check_repo_switch(body, &repos, &run.run, &run.ws) {
        Ok(request) => request,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    let mut tx = db.begin().await?;
    sqlx::query("update runs set repo_switch = $2::jsonb where id = $1").bind(&run.run_id).bind(serde_json::to_value(&request)?).execute(&mut *tx).await?;
    let from = request.from_repo_name.as_ref().map(|name| format!(" from {name}")).unwrap_or_default();
    let reason = if request.reason.is_empty() { String::new() } else { format!(" Reason: {}", request.reason) };
    let message = format!("Switching repository{from} to {} when this run ends.{reason}", request.repo_name);
    append_workstream(&mut tx, &run.workstream_id, &[("run.progress", json!({ "runId": run.run_id, "message": message }))], "worker").await?;
    tx.commit().await?;
    Ok(Ok(json!({ "repoId": request.repo_id, "message": repo_switch::repo_switch_accepted(&request) })))
}

/// `autopilot playbook set`: one command entry of the project's playbook,
/// marked with the run that recorded it.
pub async fn record_playbook(db: &PgPool, token: &str, body: &Map<String, Value>) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished; it cannot record a playbook entry", Some("playbook.record")));
    let project = sqlx::query("select id, configuration from projects where id = $1").bind(&run.project_id).fetch_optional(db).await?;
    let Some(project) = project else { return Ok(Err(Refusal::new("Unknown project"))) };
    let configuration: Option<Value> = project.try_get("configuration")?;
    let source = project_playbook::RecordSource { run_id: &run.run_id, workstream_id: &run.workstream_id, at: &js::now_iso() };
    let recorded = match project_playbook::record_playbook_entry(configuration.as_ref(), body, &source) {
        Ok(recorded) => recorded,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    let mut tx = db.begin().await?;
    sqlx::query("update projects set configuration = $2::jsonb, updated_at = now() where id = $1")
        .bind(project.try_get::<String, _>("id")?)
        .bind(&recorded.configuration)
        .execute(&mut *tx)
        .await?;
    stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    let verb = if recorded.replaced { "Replaced" } else { "Recorded" };
    Ok(Ok(json!({
        "field": recorded.field,
        "message": format!("{verb} the playbook's {} entry. Every later run of this project starts with it, and the user sees that this run recorded it.", recorded.field),
    })))
}

/// What `autopilot image add` sends, each field kept only when it is a string.
#[derive(Default)]
pub struct ImageInput {
    pub name: Option<String>,
    pub mime_type: Option<String>,
    pub data: Option<String>,
    pub caption: Option<String>,
    pub source: Option<String>,
}

/// A screenshot published by the run: stored like a user attachment and
/// referenced from one `agent.image` event.
pub async fn attach_image(db: &PgPool, data_dir: &Path, token: &str, input: &ImageInput) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished; it cannot publish an image", Some("image.add")));
    publish_run_image(db, data_dir, &run.run_id, &run.workstream_id, input).await
}

/// `publishRunImage`: a screenshot of a run, from its agent or the platform's capture step.
pub async fn publish_run_image(db: &PgPool, data_dir: &Path, run_id: &str, workstream_id: &str, input: &ImageInput) -> Result<ToolAnswer> {
    let published: i64 = sqlx::query_scalar("select count(*) from events where run_id = $1 and type = 'agent.image'").bind(run_id).fetch_one(db).await?;
    if published >= MAX_RUN_IMAGES as i64 {
        return Ok(Err(Refusal::new(format!("A run can publish at most {MAX_RUN_IMAGES} images"))));
    }
    let name = input.name.clone().unwrap_or_else(|| "screenshot.png".into());
    let mime_type = input.mime_type.clone().unwrap_or_else(|| "image/png".into());
    let attachment = match attachments::prepare_attachment(&name, &mime_type, input.data.as_deref().unwrap_or(""), 0) {
        Ok(attachment) => attachment,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    if let Some(blank) = crate::domain::png_evidence::blank_png_reason(&attachment.bytes) {
        return Ok(Err(Refusal::new(format!("The image was not attached: {blank}"))));
    }
    let duplicate: Option<String> = sqlx::query_scalar("select id from attachments where run_id = $1 and sha256 = $2 order by created_at asc limit 1")
        .bind(run_id)
        .bind(attachments::digest(&attachment.bytes))
        .fetch_optional(db)
        .await?;
    if let Some(duplicate) = duplicate {
        return Ok(Ok(json!({
            "duplicate": true,
            "url": attachments::attachment_url(&duplicate),
            "message": "This image was already published in this run; it was not attached again.",
        })));
    }
    let image = json!({
        "id": attachment.id,
        "name": attachment.name,
        "mimeType": attachment.mime_type,
        "size": attachment.size,
        "caption": js::truncate(js::trim(input.caption.as_deref().unwrap_or("")), 300),
    });
    let mut tx = db.begin().await?;
    attachments::insert_attachment(&mut tx, data_dir, &attachment, workstream_id, None, Some(run_id)).await?;
    let source = js::truncate(input.source.as_deref().unwrap_or("agent"), 40);
    append_workstream(&mut tx, workstream_id, &[("agent.image", json!({ "runId": run_id, "image": image, "source": source }))], "worker").await?;
    tx.commit().await?;
    Ok(Ok(json!({
        "image": image,
        "url": attachments::attachment_url(&attachment.id),
        "message": "Image published. It appears in the run activity and on the completed task.",
    })))
}

/// `autopilot image unavailable`: why no screenshot of the change was captured.
pub async fn report_image_unavailable(db: &PgPool, token: &str, reason: &str) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished; it cannot report a missing screenshot", Some("image.add")));
    let reason = js::truncate(js::trim(reason), MAX_CAPTURE_NOTE);
    if reason.is_empty() {
        return Ok(Err(Refusal::new("Say why the screenshot could not be captured (--reason)")));
    }
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, &run.workstream_id, &[("agent.image.missing", json!({ "runId": run.run_id, "reason": reason }))], "worker").await?;
    tx.commit().await?;
    Ok(Ok(json!({ "message": "Recorded. The completion report will say the visual evidence is missing and why." })))
}

/// The agent's environment access tools, by operation.
pub async fn access_tool(db: &PgPool, token: &str, op: &str, body: &Map<String, Value>) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished", None));
    let approval_id = text_field(body, "approvalId");
    match op {
        "propose" => access_grants::propose_access(db, &run, body).await,
        "read" => access_grants::read_access(db, &run, body).await,
        "write" => access_grants::request_write(db, &run, body).await,
        "write-status" => access_grants::write_status(db, &run, &approval_id).await,
        "write-authorize" => access_grants::authorize_write(db, &run, &approval_id).await,
        "write-complete" => access_grants::complete_write(db, &run, &approval_id, body.get("result")).await,
        _ => Ok(Err(Refusal::new(format!("Unknown access operation: {op}")))),
    }
}

/// `autopilot discovery record`: the engineering agent's discovery result.
pub async fn record_discovery_tool(db: &PgPool, token: &str, raw: &Value) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished; it cannot record discovery", Some("discovery.record")));
    // A run that can request access must have asked before it records a block.
    let can_ask = verify_run_tool_access(db, &text_field(&run.lease, "id"), "investigate", &run.project_id).await?.is_none();
    discovery::record_discovery(db, &run, raw, can_ask).await
}

fn said(note: Option<&str>) -> String {
    note.map(js::trim).filter(|note| !note.is_empty()).map(|note| format!("\n\nThe user said: {note}")).unwrap_or_default()
}

/// `autopilot discovery wait`: the user's answer to the run's access request
/// or choice of approach, in the tool-approval words (pending, allow, deny).
pub async fn discovery_access_status(db: &PgPool, token: &str, approval_id: Option<&Value>) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished", None));
    let approval_id = js::to_string(approval_id).unwrap_or_default();
    let approval = sqlx::query(
        "select status, note, action, scope->>'projectTaskId' as project_task_id from approvals
          where id = $1 and run_id = $2 and action in ($3, $4)",
    )
    .bind(&approval_id)
    .bind(&run.run_id)
    .bind(DISCOVERY_ACCESS_ACTION)
    .bind(DISCOVERY_CHOICE_ACTION)
    .fetch_optional(db)
    .await?;
    let Some(approval) = approval.map(|row| node_row(&row)) else { return Ok(Err(Refusal::new("Unknown access request"))) };
    let action = approval.get("action").and_then(Value::as_str).unwrap_or_default();
    let choice = action == DISCOVERY_CHOICE_ACTION;
    if approval.get("status").and_then(Value::as_str) == Some("pending") {
        let message = discovery_waiting(action, &approval_id);
        return Ok(Ok(json!({ "decision": "pending", "approvalId": approval_id, "message": message })));
    }
    let approved = approval.get("status").and_then(Value::as_str) == Some("approved");
    let note = approval.get("note").and_then(Value::as_str);
    let message = if choice {
        let task_id = optional_text(&approval, "project_task_id");
        let task = match task_id {
            Some(task_id) => sqlx::query("select * from project_tasks where id = $1").bind(task_id).fetch_optional(db).await?.map(|row| node_row(&row)),
            None => None,
        };
        match task.as_ref().and_then(discovery::discovery_choice_brief_from_row).filter(|_| approved) {
            Some(brief) => brief,
            None => format!("The user did not choose an approach.{}\n\nStop now: nothing is implemented until an approach is chosen.", said(note)),
        }
    } else if approved {
        let lead = if said(note).is_empty() { "The user gave the access you asked for." } else { "The user answered your access request." };
        format!(
            "{lead}{}\n\nDiscovery is open again on this run: inspect what you could not before, then record discovery again with `{DISCOVERY_RECORD_COMMAND}`.",
            said(note)
        )
    } else {
        format!("The user declined the access request.{}\n\nStop now: nothing is implemented until the access is supplied.", said(note))
    };
    let mut answer = json!({ "decision": if approved { "allow" } else { "deny" }, "approvalId": approval_id });
    if let Some(note) = approval.get("note").filter(|note| !note.is_null()) {
        answer["note"] = note.clone();
    }
    answer["message"] = json!(message);
    Ok(Ok(answer))
}

/// `autopilot investigate status`: the decision on an approval this run asked for.
pub async fn investigate_status(db: &PgPool, token: &str, approval_id: Option<&Value>) -> Result<ToolAnswer> {
    let run = run_or_refuse!(tool_run(db, token, "The run has already finished", Some("investigate")));
    investigation_decision(db, &run.run_id, &js::to_string(approval_id).unwrap_or_default()).await
}

/// `Investigations.status`: where an investigation approval of this run stands.
pub async fn investigation_decision(db: &PgPool, run_id: &str, approval_id: &str) -> Result<ToolAnswer> {
    let approval = sqlx::query(
        "select status, note, action from approvals
          where id = $1 and run_id = $2 and action in ('investigate_target', 'investigate_command', 'access_write')",
    )
    .bind(approval_id)
    .bind(run_id)
    .fetch_optional(db)
    .await?;
    let Some(approval) = approval.map(|row| node_row(&row)) else { return Ok(Err(Refusal::new("Unknown approval"))) };
    Ok(Ok(match approval.get("status").and_then(Value::as_str) {
        Some("pending") => json!({ "decision": "pending", "message": "Waiting for the user's decision in Autopilot." }),
        Some("approved") => {
            let message = match approval.get("action").and_then(Value::as_str) {
                Some("investigate_target") => "Target approved.",
                Some("access_write") => "Write approved: run the same command again with --approval to perform it once.",
                _ => "Approved.",
            };
            json!({ "decision": "allow", "message": message })
        }
        _ => {
            let note = optional_text(&approval, "note");
            let mut answer = json!({ "decision": "deny" });
            if let Some(note) = &note {
                answer["note"] = json!(note);
            }
            answer["message"] = json!(investigation_declined_message(note.as_deref()));
            answer
        }
    }))
}
