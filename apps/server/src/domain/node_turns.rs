use std::collections::HashMap;
use std::sync::OnceLock;

use autopilot_contracts::agent_roles::AgentJob;
use autopilot_contracts::js;
use regex::Regex;
use autopilot_contracts::chat::{ChatSurface, AGENT_TURN_TYPES};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::domain::ids::new_id;
use crate::domain::lease_fence::{last_progress, Fence, PROGRESS_MINUTES};
use crate::domain::projector::lock_workstream;
use crate::domain::{mcp_access, owed_messages, owed_starts, owed_steps, step_messages, workstream_steps};
use crate::domain::review_handoffs::Moving;
use crate::domain::runtimes::public_key;
use crate::domain::store::append_chat;
use crate::plugin_host::PluginHost;

pub const TURN_ID: &str = "nturn";
pub const NO_WORKSTREAM: &str = "This turn is not listed as a workstream, so it has nowhere to show this.";
const UNREAD: &str = "It had not read the last message to it.";
const UNREAD_AND_FAILED: &str = "It had not read the last message to it. If this is tried again, the new turn reads it.";
/// The error of a turn that a restart of the server cut off.
pub const RESTARTED: &str = "The platform restarted while this turn was in flight.";

fn text(input: &Value, name: &str) -> String {
    input.get(name).and_then(Value::as_str).unwrap_or_default().trim().to_string()
}

fn optional(input: &Value, name: &str) -> Option<String> {
    Some(text(input, name)).filter(|value| !value.is_empty())
}

/// The turn as the harness chosen for its node takes it.
pub fn on_harness(mut turn: Value, harness: crate::domain::task_worker::NodeTurnHarness) -> Value {
    turn["adapter"] = Value::String(harness.adapter);
    if let Some(note) = harness.fell_back {
        let objective = turn["objective"]
            .as_str()
            .unwrap_or_default()
            .trim_end()
            .to_string();
        turn["objective"] = Value::String(
            format!("{objective}\n\nHarness: {note}")
                .trim_start()
                .to_string(),
        );
    }
    if let Some(model) = harness.model {
        turn["model"] = Value::String(model);
    }
    if let Some(profile_id) = harness.profile_id {
        turn["profileId"] = Value::String(profile_id);
    }
    turn
}

pub async fn enqueue_on_harness(db: &PgPool, turn: Value, harness: crate::domain::task_worker::NodeTurnHarness) -> Result<String, String> {
    let queued = enqueue_node_turn(db, &on_harness(turn, harness)).await?;
    Ok(queued["id"].as_str().unwrap_or_default().to_string())
}

pub async fn enqueue_node_turn(db: &PgPool, input: &Value) -> Result<Value, String> {
    let mut tx = db.begin().await.map_err(|err| err.to_string())?;
    let id = insert_turn(&mut tx, input).await?;
    tx.commit().await.map_err(|err| err.to_string())?;
    workstream_steps::open_step(db, &id).await;
    Ok(json!({ "id": id }))
}

/// Queues a turn under the id it names, or a new one. The caller lists it with `open_step` once that is committed.
pub async fn insert_turn(tx: &mut PgConnection, input: &Value) -> Result<String, String> {
    static AGENT: OnceLock<Regex> = OnceLock::new();
    let agent_pattern = AGENT.get_or_init(|| Regex::new(r"^[a-z0-9.-]+/[a-z0-9.-]+$").expect("valid pattern"));
    let (agent, project_id, title, objective, adapter) =
        (text(input, "agent"), text(input, "projectId"), text(input, "title"), text(input, "objective"), text(input, "adapter"));
    if !agent_pattern.is_match(&agent) {
        return Err("A node turn names its container as <plugin>/<contribution>.".into());
    }
    if project_id.is_empty() || title.is_empty() || adapter.is_empty() {
        return Err("A node turn needs a project, a title and a harness.".into());
    }
    if title.encode_utf16().count() > 200 {
        return Err("A node turn's title is at most 200 characters.".into());
    }
    if objective.encode_utf16().count() > 16_000 {
        return Err("A node turn's objective is at most 16000 characters.".into());
    }
    let fail = |err: sqlx::Error| err.to_string();
    let project: Option<String> =
        sqlx::query_scalar("select id from projects where id = $1").bind(&project_id).fetch_optional(&mut *tx).await.map_err(fail)?;
    if project.is_none() {
        return Err("That project does not exist.".into());
    }
    let workstream_id = optional(input, "workstreamId");
    if let Some(id) = &workstream_id {
        if !in_project(tx, "workstreams", id, &project_id).await.map_err(fail)? {
            return Err("That workstream is not in this project.".into());
        }
    }
    let project_task_id = optional(input, "projectTaskId");
    if let Some(id) = &project_task_id {
        if !in_project(tx, "project_tasks", id, &project_id).await.map_err(fail)? {
            return Err("That ticket is not in this project.".into());
        }
    }
    let id = optional(input, "id").unwrap_or_else(|| new_id(TURN_ID));
    let instructions: Vec<String> = input
        .get("instructions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .take(20)
        .collect();
    let model = js::truncate(input.get("model").and_then(Value::as_str).unwrap_or_default(), 120);
    sqlx::query(
        "insert into node_turns (id, project_id, agent, workstream_id, project_task_id, adapter, model, profile_id, title, objective, instructions)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11::jsonb)",
    )
    .bind(&id)
    .bind(&project_id)
    .bind(&agent)
    .bind(&workstream_id)
    .bind(&project_task_id)
    .bind(&adapter)
    .bind(&model)
    .bind(optional(input, "profileId"))
    .bind(&title)
    .bind(&objective)
    .bind(json!(instructions))
    .execute(&mut *tx)
    .await
    .map_err(fail)?;
    if workstream_id.is_none() {
        owed_starts::settle_with(tx, project_task_id.as_deref(), None).await.map_err(fail)?;
        if let Some(ticket_id) = &project_task_id {
            owed_steps::settle_discovery_of(tx, ticket_id).await.map_err(fail)?;
        }
    }
    Ok(id)
}

async fn in_project(tx: &mut PgConnection, table: &str, id: &str, project_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(&format!("select exists (select 1 from {table} where id = $1 and project_id = $2)")).bind(id).bind(project_id).fetch_one(tx).await
}

/// Queues what an ended turn was asked once more, as a new turn.
pub async fn repeat_turn(tx: &mut PgConnection, turn_id: &str, next_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "insert into node_turns (id, project_id, agent, workstream_id, project_task_id, adapter, model, profile_id, title, objective, instructions)
         select $2, project_id, agent, workstream_id, project_task_id, adapter, model, profile_id, title, objective, instructions from node_turns where id = $1",
    )
    .bind(turn_id)
    .bind(next_id)
    .execute(tx)
    .await?;
    Ok(())
}

pub async fn running_on(db: &PgPool, runtime_ids: &[&str]) -> sqlx::Result<HashMap<String, i64>> {
    Ok(sqlx::query_as("select runtime_id, count(*)::bigint from node_turns where status in ('leased','running') and runtime_id = any($1) group by runtime_id")
        .bind(runtime_ids)
        .fetch_all(db)
        .await?
        .into_iter()
        .collect())
}

#[derive(Clone)]
pub struct NodeTurn {
    pub id: String,
    pub project_id: String,
    pub agent: String,
    pub workstream_id: Option<String>,
    pub runtime_id: Option<String>,
    pub step_workstream_id: Option<String>,
}

fn node_turn(row: &sqlx::postgres::PgRow) -> sqlx::Result<NodeTurn> {
    Ok(NodeTurn {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        agent: row.try_get("agent")?,
        workstream_id: row.try_get("workstream_id")?,
        runtime_id: row.try_get("runtime_id")?,
        step_workstream_id: row.try_get("step_workstream_id")?,
    })
}

const TURN_COLUMNS: &str = "id, project_id, agent, workstream_id, runtime_id, step_workstream_id";

pub async fn fence(db: &PgPool, runtime_id: &str, fence: &Fence<'_>) -> sqlx::Result<Option<NodeTurn>> {
    let (Some(run_id), Some(lease_id), Some(epoch)) = (fence.run_id, fence.lease_id, fence.epoch) else { return Ok(None) };
    sqlx::query(&format!(
        "select {TURN_COLUMNS} from node_turns where id = $1 and lease_id = $2 and epoch = $3 and runtime_id = $4 and status = 'running'"
    ))
    .bind(run_id)
    .bind(lease_id)
    .bind(epoch)
    .bind(runtime_id)
    .fetch_optional(db)
    .await?
    .as_ref()
    .map(node_turn)
    .transpose()
}

pub async fn heartbeat(db: &PgPool, turn: &NodeTurn) -> sqlx::Result<()> {
    sqlx::query("update node_turns set lease_expires_at = now() + interval '60 seconds' where id = $1").bind(&turn.id).execute(db).await?;
    Ok(())
}

pub async fn on_event(db: &PgPool, turn: &NodeTurn, message: &Value) -> sqlx::Result<()> {
    let event = message.get("event").unwrap_or(&Value::Null);
    let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
    if let Some(step) = &turn.step_workstream_id {
        if AGENT_TURN_TYPES.contains(&kind) {
            keep_on_step(db, turn, step, kind, event.get("payload").unwrap_or(&Value::Null)).await;
        }
    }
    let Some(workstream_id) = &turn.workstream_id else { return Ok(()) };
    if kind != "session.started" {
        return Ok(());
    }
    let payload = event.get("payload").unwrap_or(&Value::Null);
    let session_id = js::to_string(payload.get("sessionId")).unwrap_or_default();
    let session_id = js::trim(&session_id);
    if session_id.is_empty() {
        return Ok(());
    }
    sqlx::query("insert into sessions (id, node_turn_id, workstream_id, harness_session_id, resumable) values ($1,$2,$3,$4,$5)")
        .bind(new_id("sess"))
        .bind(&turn.id)
        .bind(workstream_id)
        .bind(session_id)
        .bind(payload.get("resumable") != Some(&Value::Bool(false)))
        .execute(db)
        .await?;
    Ok(())
}

async fn keep_on_step(db: &PgPool, turn: &NodeTurn, step: &str, kind: &str, reported: &Value) {
    let mut payload = Map::new();
    payload.insert("runId".into(), json!(turn.id));
    if let Value::Object(fields) = reported {
        payload.extend(fields.clone());
    }
    let kept = async {
        autopilot_contracts::events::parse_event(kind, Some(&Value::Object(payload.clone()))).map_err(|err| anyhow::anyhow!("{err}"))?;
        let mut tx = db.begin().await?;
        append_chat(&mut tx, ChatSurface::Workstream, step, Some(&turn.id), kind, &payload, "worker").await?;
        tx.commit().await?;
        anyhow::Ok(())
    };
    if let Err(err) = kept.await {
        eprintln!("[server] could not keep node turn {}'s {kind} on its workstream: {err:#}", turn.id);
    }
}

pub fn completion(message: &Value) -> (&'static str, Option<String>, Option<String>, Value) {
    let status = match message.get("status").and_then(Value::as_str) {
        Some("completed") => "completed",
        Some("cancelled") => "cancelled",
        _ => "failed",
    };
    let text = |name: &str| message.get(name).and_then(Value::as_str).map(str::to_string);
    let output = message.get("output").filter(|value| !value.is_null()).or_else(|| message.get("artifact")).cloned().unwrap_or(Value::Null);
    (status, text("error"), text("summary"), output)
}

pub async fn record_checkout(db: &PgPool, turn: &NodeTurn, message: &Value) -> sqlx::Result<bool> {
    let sha = |name: &str| message.get(name).and_then(Value::as_str).filter(|sha| !sha.is_empty()).map(str::to_string);
    let own: Option<bool> = sqlx::query_scalar("update node_turns set base_sha = coalesce($2, base_sha), head_sha = coalesce($3, head_sha) where id = $1 returning branch is not null")
        .bind(&turn.id)
        .bind(sha("baseSha"))
        .bind(sha("headSha"))
        .fetch_optional(db)
        .await?;
    Ok(own == Some(true))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Finished {
    Ended,
    /// A message came that it had not read, so it is queued for another pass and nobody is told an answer.
    GoesOn,
    /// It was over before.
    Not,
}

/// How a turn ended, or how its worker says one pass of it did.
pub struct TurnEnding<'a> {
    pub status: &'a str,
    pub error: Option<&'a str>,
    pub summary: Option<&'a str>,
    pub output: &'a Value,
}

pub async fn finish(db: &PgPool, host: &PluginHost, turn: &NodeTurn, status: &str, error: Option<&str>) -> anyhow::Result<bool> {
    Ok(end(db, host, turn, &TurnEnding { status, error, summary: None, output: &Value::Null }, false).await? == Finished::Ended)
}

/// Takes the worker's word that the turn is over.
pub async fn complete(db: &PgPool, host: &PluginHost, turn: &NodeTurn, ending: &TurnEnding<'_>) -> anyhow::Result<Finished> {
    end(db, host, turn, ending, true).await
}

async fn end(db: &PgPool, host: &PluginHost, turn: &NodeTurn, ending: &TurnEnding<'_>, by_worker: bool) -> anyhow::Result<Finished> {
    let TurnEnding { status, error, summary, output } = *ending;
    let mut tx = db.begin().await?;
    let mut unread = false;
    if let Some(step) = &turn.step_workstream_id {
        lock_workstream(&mut tx, step).await?;
        unread = owed_messages::goes_on(&mut *tx, step).await?;
        if unread && by_worker && status != "failed" {
            let again: Option<String> = sqlx::query_scalar(
                "update node_turns set status = 'queued', lease_id = null, lease_expires_at = null, runtime_id = null, started_at = null, summary = $2
                  where id = $1 and status = 'running' returning id",
            )
            .bind(&turn.id)
            .bind(summary)
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            if again.is_none() {
                return Ok(Finished::Not);
            }
            workstream_steps::step_goes_on(db, &turn.id).await;
            return Ok(Finished::GoesOn);
        }
        if unread {
            step_messages::give(&mut tx, step, &turn.id).await?;
        }
    }
    let ended: Option<String> = sqlx::query_scalar(
        "update node_turns
            set status = $2, error = $3, summary = $4, output = $5::jsonb, finished_at = now(), lease_expires_at = null
          where id = $1 and status not in ('completed','failed','cancelled')
          returning id",
    )
    .bind(&turn.id)
    .bind(status)
    .bind(error)
    .bind(summary)
    .bind(Some(output).filter(|output| !output.is_null()))
    .fetch_optional(&mut *tx)
    .await?;
    if ended.is_none() {
        return Ok(Finished::Not);
    }
    tx.commit().await?;
    let said = if status == "completed" { summary } else { error }.unwrap_or_default();
    let said = if unread { format!("{said} {}", if status == "failed" { UNREAD_AND_FAILED } else { UNREAD }).trim().to_string() } else { said.to_string() };
    workstream_steps::step_moved(db, &turn.id, status, Some(&said)).await;
    if let Err(err) = tell_handler(db, host, &turn.id).await {
        eprintln!("[server] the {} turn handler failed: {err:#}", turn.agent);
    }
    Ok(Finished::Ended)
}

/// Gives the plugin that asked for a turn what became of it, as it is stored.
pub async fn tell_handler(db: &PgPool, host: &PluginHost, turn_id: &str) -> anyhow::Result<()> {
    let Some(row) = sqlx::query("select * from node_turns where id = $1").bind(turn_id).fetch_optional(db).await? else { return Ok(()) };
    let agent: String = row.try_get("agent")?;
    if !host.handles_turns(&agent) {
        return Ok(());
    }
    let workstream_id: Option<String> = row.try_get("workstream_id")?;
    let optional = |name: &str| row.try_get::<Option<String>, _>(name);
    let checkout = match optional("branch")? {
        Some(branch) => json!({ "branch": branch, "baseSha": optional("base_sha")?, "headSha": optional("head_sha")? }),
        None => Value::Null,
    };
    let result = json!({
        "turnId": turn_id,
        "accessDenied": row.try_get::<Value, _>("access_denied")?,
        "checkout": checkout,
        "projectId": optional("project_id")?,
        "agent": agent,
        "workstreamId": workstream_id,
        "status": optional("status")?,
        "summary": optional("summary")?,
        "error": optional("error")?,
        "output": row.try_get::<Option<Value>, _>("output")?,
    });
    let _moving = workstream_id.as_deref().map(Moving::hold);
    host.turns_result(&agent, result).await.map(drop).map_err(|err| anyhow::anyhow!(err.message))
}

/// Ends the running reviews that did nothing new for as long as a run may.
pub async fn end_stuck(db: &PgPool, host: &PluginHost, hub: &crate::domain::worker_hub::WorkerHub) -> anyhow::Result<()> {
    let progress = last_progress("e.chat_surface = 'workstream' and e.chat_id = n.step_workstream_id and e.turn_id = n.id", "n.started_at");
    let turns: Vec<NodeTurn> = sqlx::query(&format!(
        "select {TURN_COLUMNS} from node_turns n where status = 'running' and agent = $1
            and started_at < now() - make_interval(mins => {PROGRESS_MINUTES}) and (select max(at) from ({progress}) steps) < now() - make_interval(mins => {PROGRESS_MINUTES})"
    ))
    .bind(crate::plugins::review::REVIEW_AGENT)
    .fetch_all(db)
    .await?
    .iter()
    .map(node_turn)
    .collect::<sqlx::Result<_>>()?;
    for turn in turns {
        let error = format!("No progress for {PROGRESS_MINUTES} minutes: the reviewer was busy but did nothing new.");
        if finish(db, host, &turn, "failed", Some(&error)).await? {
            if let Some(runtime_id) = &turn.runtime_id {
                hub.cancel_turn(runtime_id, &turn.id);
            }
        }
    }
    Ok(())
}

/// Whether a turn of this agent gets a token: for its steps, its updates and what the guardrails ask.
pub fn holds_token(agent: &str) -> bool {
    agent == crate::plugins::review::REVIEW_AGENT || agent == crate::plugins::discovery_assess::DISCOVERY_AGENT
}

pub async fn running_turn_for_token(db: &PgPool, token: &str) -> sqlx::Result<Option<NodeTurn>> {
    if token.is_empty() {
        return Ok(None);
    }
    let row = sqlx::query(&format!("select {TURN_COLUMNS} from node_turns where tool_token = $1 and status = 'running' order by created_at desc limit 1")).bind(token).fetch_optional(db).await?;
    row.as_ref().map(node_turn).transpose()
}

pub async fn record_access_denied(db: &PgPool, turn_id: &str, call: &str) -> sqlx::Result<()> {
    sqlx::query("update node_turns set access_denied = access_denied || to_jsonb($2::text) where id = $1").bind(turn_id).bind(call).execute(db).await?;
    Ok(())
}

async fn turns_where(db: &PgPool, condition: &str) -> sqlx::Result<Vec<NodeTurn>> {
    sqlx::query(&format!("select {TURN_COLUMNS} from node_turns where {condition}")).fetch_all(db).await?.iter().map(node_turn).collect()
}

pub async fn expire(db: &PgPool, host: &PluginHost) -> anyhow::Result<Vec<String>> {
    let mut freed = Vec::new();
    for turn in turns_where(db, "status = 'running' and lease_expires_at < now()").await? {
        if finish(db, host, &turn, "failed", Some("The lease ran out before the turn finished.")).await? {
            freed.extend(turn.runtime_id);
        }
    }
    Ok(freed)
}

pub async fn cancel_where(db: &PgPool, host: &PluginHost, hub: Option<&crate::domain::worker_hub::WorkerHub>, condition: &str, bind: &str, reason: &str) -> anyhow::Result<Vec<String>> {
    let turns: Vec<NodeTurn> = sqlx::query(&format!("select {TURN_COLUMNS} from node_turns where status in ('queued','leased','running') and ({condition})"))
        .bind(bind)
        .fetch_all(db)
        .await?
        .iter()
        .map(node_turn)
        .collect::<sqlx::Result<_>>()?;
    let mut ended = Vec::new();
    for turn in turns {
        if finish(db, host, &turn, "cancelled", Some(reason)).await? {
            if let (Some(hub), Some(runtime_id)) = (hub, turn.runtime_id.as_deref()) {
                hub.cancel_turn(runtime_id, &turn.id);
            }
            ended.push(turn.id);
        }
    }
    Ok(ended)
}

pub async fn recover(db: &PgPool, host: &PluginHost) -> anyhow::Result<usize> {
    let turns = turns_where(db, "status in ('leased','running')").await?;
    for turn in &turns {
        finish(db, host, turn, "failed", Some(RESTARTED)).await?;
    }
    Ok(turns.len())
}

fn instructions_of(value: Option<&Value>) -> Vec<String> {
    let parsed = value.map(crate::db::stored_json).unwrap_or(Value::Null);
    parsed.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|line| !js::trim(line).is_empty()).map(str::to_string).collect()
}

async fn fail_claim(db: &PgPool, host: &PluginHost, turn: &serde_json::Map<String, Value>, error: &str) -> anyhow::Result<()> {
    let turn = NodeTurn {
        id: turn.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
        project_id: turn.get("project_id").and_then(Value::as_str).unwrap_or_default().to_string(),
        agent: turn.get("agent").and_then(Value::as_str).unwrap_or_default().to_string(),
        workstream_id: turn.get("workstream_id").and_then(Value::as_str).map(str::to_string),
        runtime_id: turn.get("runtime_id").and_then(Value::as_str).map(str::to_string),
        step_workstream_id: turn.get("step_workstream_id").and_then(Value::as_str).map(str::to_string),
    };
    finish(db, host, &turn, "failed", Some(error)).await.map(drop)
}

#[derive(Clone, Copy)]
pub struct Reaches {
    pub git: bool,
    pub forge_workspace: bool,
}

type CheckoutRow = (String, String, Option<String>, Option<bool>, Option<String>, Option<String>);

pub fn own_branch(agent: &str, turn_id: &str) -> String {
    let name = agent.split('/').next().and_then(|plugin| plugin.rsplit('.').next()).filter(|name| !name.is_empty()).unwrap_or("turn");
    format!("{name}/{turn_id}")
}

async fn workstream_checkout(db: &PgPool, host: &PluginHost, runtime_id: &str, reaches: Reaches, workstream_id: &str, own: &str) -> anyhow::Result<Option<(Value, String, String, String)>> {
    use crate::domain::forge_workspace::fixed_workspace_mode;
    if !reaches.git || !reaches.forge_workspace {
        return Ok(None);
    }
    let row: Option<CheckoutRow> = sqlx::query_as(
        "select w.branch, w.base_branch, w.workspace_mode, w.repo_ready, w.repo_id, r.remote_url
           from workstreams w join repos r on r.id = w.repo_id where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let Some((branch, base, mode, ready, Some(repo_id), Some(url))) = row else { return Ok(None) };
    if fixed_workspace_mode(mode.as_deref(), ready) != Some("forge") || url.trim().is_empty() {
        return Ok(None);
    }
    let key = public_key(db, runtime_id).await?;
    let access = host.sealed_forge_access(&url, key.as_deref()).await;
    if access.is_null() {
        return Ok(None);
    }
    let note = format!(
        "Working directory: a checkout of {url} on your own branch {own}, started from the head of {branch}, the pull request under review (its base is {base}). Read and run what you need to check the change, such as the code, the tests and the CI results through the forge's command line when it is installed. What you commit is pushed to {own}, never to {branch}. The platform posts your comments and merges."
    );
    Ok(Some((own_branch_lease(&repo_id, own, &branch, &url, access), own.to_string(), branch, note)))
}

fn own_branch_lease(repo_id: &str, own: &str, branch: &str, url: &str, access: Value) -> Value {
    json!({
        "mode": "forge", "repoId": repo_id, "branch": own, "baseBranch": branch, "expectedHead": null,
        "forge": { "url": url, "access": access, "refreshUrl": crate::domain::forge_workspace::FORGE_ACCESS_PATH },
    })
}

async fn discovery_repositories(db: &PgPool, host: &PluginHost, runtime_id: &str, project_id: &str) -> anyhow::Result<Result<(Vec<Value>, String), String>> {
    use crate::plugins::discovery::repository_unavailable;
    let rows: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("select name, remote_url, default_branch from repos where project_id = $1 order by sort_order asc, created_at asc").bind(project_id).fetch_all(db).await?;
    let key = public_key(db, runtime_id).await?;
    let mut repositories = Vec::new();
    let mut lines = Vec::new();
    for (name, remote, branch) in rows {
        let url = remote.as_deref().map(js::trim).unwrap_or_default().to_string();
        if url.is_empty() {
            return Ok(Err(repository_unavailable(&name, "it has no remote the worker can clone from")));
        }
        let branch = branch.map(|branch| js::trim(&branch).to_string()).filter(|branch| !branch.is_empty()).unwrap_or_else(|| "main".into());
        let folder = autopilot_contracts::worker::repository_folder(&name);
        let access = host.sealed_forge_access(&url, key.as_deref()).await;
        lines.push(format!("- {folder}/ is {name} at {branch}"));
        repositories.push(json!({ "name": folder, "branch": branch, "forge": { "url": url, "access": access } }));
    }
    let note = format!(
        "Working directory: the project's repositories are already checked out here at their default branch, in these folders, and are current: read the code from them.\n{}",
        lines.join("\n")
    );
    Ok(Ok((repositories, note)))
}

pub async fn claim_turn(db: &PgPool, host: &PluginHost, (data_dir, public_url): (&std::path::Path, &str), runtime_id: &str, reaches: Reaches, turn_id: &str) -> anyhow::Result<Option<Value>> {
    use crate::domain::harness_resolver::check_harness_access;
    use autopilot_contracts::views::{project_harness_account, project_harness_policy};

    let Some(row) = sqlx::query("select * from node_turns where id = $1 and status = 'queued'").bind(turn_id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let turn = crate::db::node_row(&row);
    let field = |key: &str| turn.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let adapter = field("adapter");
    let stored: Option<Option<Value>> = sqlx::query_scalar("select configuration from projects where id = $1").bind(field("project_id")).fetch_optional(db).await?;
    let configuration = Value::Object(crate::domain::app_settings::effective_configuration(db, &stored.flatten().unwrap_or(Value::Null)).await?);
    let policy = project_harness_policy(&configuration);
    let profile_id = turn.get("profile_id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_string);
    let profile_id = profile_id.or_else(|| project_harness_account(&policy, &adapter).map(str::to_string));
    let accounts = crate::domain::accounts::configured(db).await?;
    let account = match check_harness_access(db, &policy, &adapter, profile_id.as_deref(), &accounts).await? {
        Ok(account) => account,
        Err(error) => {
            fail_claim(db, host, &turn, &error).await?;
            return Ok(None);
        }
    };
    let profile_id = account.profile_id;
    let delivered = crate::domain::harness_credentials::lease_credential_for(db, runtime_id, profile_id.as_deref()).await?;
    if !delivered.ok {
        let reason = crate::domain::harness_credentials::credential_unavailable_reason(&delivered.error.unwrap_or_default());
        sqlx::query("update node_turns set waiting = $2 where id = $1 and status = 'queued'").bind(turn_id).bind(reason).execute(db).await?;
        return Ok(None);
    }
    let lease_id = new_id("nlease");
    let mut tx = db.begin().await?;
    let step: Option<String> = sqlx::query_scalar("select step_workstream_id from node_turns where id = $1").bind(turn_id).fetch_one(&mut *tx).await?;
    if let Some(step) = &step {
        lock_workstream(&mut tx, step).await?;
    }
    let epoch: Option<i32> = sqlx::query_scalar(
        "update node_turns
            set status = 'running', runtime_id = $2, lease_id = $3, epoch = epoch + 1,
                lease_expires_at = now() + interval '60 seconds', started_at = coalesce(started_at, now()), waiting = null
          where id = $1 and status = 'queued'
          returning epoch",
    )
    .bind(turn_id)
    .bind(runtime_id)
    .bind(&lease_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(epoch) = epoch else { return Ok(None) };
    let given = match &step {
        Some(step) => step_messages::give(&mut tx, step, turn_id).await?,
        None => None,
    };
    tx.commit().await?;
    let asked = given.unwrap_or_else(|| field("objective"));
    workstream_steps::step_moved(db, turn_id, "running", None).await;
    let profile = match &profile_id {
        Some(id) => crate::domain::harness_profiles::profile_payload(db, id).await?,
        None => None,
    };
    let built = async {
        let settings = profile.as_ref().map_or(Value::Null, |profile| profile["settings"].clone());
        let input = crate::domain::credential_broker::ResolveBillingInput {
            adapter: &adapter,
            profile_id: profile_id.as_deref(),
            profile_settings: &settings,
            project_configuration: &configuration,
        };
        let (billing, broker) = match crate::domain::credential_broker::bill_turn(db, "node_turns", turn_id, &input).await? {
            Ok(billed) => billed,
            Err(error) => return Ok(Err(error)),
        };
        let options = autopilot_contracts::worker_protocol::LeaseChatOptions { instructions: Some(instructions_of(turn.get("instructions"))), ..Default::default() };
        let chat = autopilot_contracts::worker_protocol::lease_chat_for(&field("agent"), &options);
        let harness_resume = chat.as_ref().and_then(|chat| chat.session) == Some(autopilot_contracts::chat::ChatSession::HarnessResume);
        let workstream_id = turn.get("workstream_id").and_then(Value::as_str).map(str::to_string);
        let resume = match &workstream_id {
            Some(workstream_id) => crate::domain::harness_session::resume_session_id(db, workstream_id, &adapter, runtime_id).await?,
            None => None,
        };
        let wants_checkout = chat.as_ref().is_some_and(|chat| chat.workspace == autopilot_contracts::chat::ChatWorkspace::GitWorktree);
        let own = own_branch(&field("agent"), turn_id);
        let checkout = match (&workstream_id, wants_checkout) {
            (Some(workstream_id), true) => workstream_checkout(db, host, runtime_id, reaches, workstream_id, &own).await?,
            _ => None,
        };
        if checkout.is_some() {
            sqlx::query("update node_turns set branch = $2 where id = $1").bind(turn_id).bind(&own).execute(db).await?;
        }
        let workspace = match (&workstream_id, harness_resume) {
            (Some(workstream_id), true) => data_dir.join("node-turns").join(workstream_id).join("session"),
            _ => data_dir.join("node-turns").join(turn_id),
        };
        let project_id = turn.get("project_id").and_then(Value::as_str);
        let mcp = crate::domain::project_mcps::lease_project_mcp(db, project_id, AgentJob::Step(&field("agent")), runtime_id).await?;
        let mut lease = serde_json::Map::new();
        lease.insert("type".into(), json!("lease"));
        if let Some(mcp) = mcp {
            lease.insert("mcp".into(), mcp);
        }
        let mut chat_block = serde_json::to_value(&chat)?;
        if wants_checkout && checkout.is_none() {
            chat_block["workspace"] = json!("scratch");
        }
        lease.insert("chat".into(), chat_block);
        lease.insert("leaseId".into(), json!(lease_id));
        lease.insert("epoch".into(), json!(epoch));
        lease.insert("runId".into(), json!(turn_id));
        let lease_workstream = match (&checkout, &workstream_id) {
            (None, Some(workstream_id)) => workstream_id.clone(),
            _ => turn_id.to_string(),
        };
        lease.insert("workstreamId".into(), json!(lease_workstream));
        lease.insert("adapter".into(), json!(adapter));
        lease.insert("model".into(), json!(field("model")));
        lease.insert("profile".into(), profile.clone().unwrap_or(Value::Null));
        lease.insert("credential".into(), if billing["mode"] == "subscription" { Value::Null } else { delivered.credential.clone() });
        lease.insert("billing".into(), billing);
        if let Some(broker) = broker {
            lease.insert("broker".into(), broker);
        }
        lease.insert("resumeSessionId".into(), json!(resume));
        if holds_token(&field("agent")) {
            let approval_url = crate::domain::tools::tool_approval_url(public_url, &configuration);
            let tool_token = crate::domain::ids::random_uuid();
            sqlx::query("update node_turns set tool_token = $2, access_denied = '[]'::jsonb where id = $1").bind(turn_id).bind(&tool_token).execute(db).await?;
            lease.insert("tools".into(), json!({ "openChangeUrl": null, "imageUrl": "", "approvalUrl": approval_url, "mcpUrl": mcp_access::url(public_url), "token": tool_token }));
        }
        let mut objective = match &checkout {
            Some((.., note)) => format!("{note}\n\n{asked}"),
            None => asked,
        };
        if field("agent") == crate::plugins::discovery_assess::DISCOVERY_AGENT {
            match discovery_repositories(db, host, runtime_id, project_id.unwrap_or_default()).await? {
                Ok((repositories, note)) => {
                    lease.insert("repositories".into(), json!(repositories));
                    objective = format!("{note}\n\n{objective}");
                }
                Err(error) => return Ok(Err(error)),
            }
        }
        lease.insert("task".into(), json!({ "title": field("title"), "objective": objective, "risk": "low" }));
        match checkout {
            Some((git, branch, base, _)) => {
                lease.insert("git".into(), git);
                lease.insert("workspace".into(), json!({ "path": "", "branch": branch, "baseBranch": base, "baseRef": "", "repoPath": "" }));
            }
            None => {
                lease.insert("workspace".into(), json!({ "path": workspace.to_string_lossy(), "branch": "", "baseBranch": "", "baseRef": "", "repoPath": "" }));
            }
        }
        anyhow::Ok(Ok(Value::Object(lease)))
    }
    .await;
    match built {
        Ok(Ok(lease)) => Ok(Some(lease)),
        Ok(Err(error)) => {
            fail_claim(db, host, &turn, &error).await?;
            Ok(None)
        }
        Err(err) => {
            fail_claim(db, host, &turn, &format!("{err:#}")).await?;
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_turn_works_on_its_own_branch_started_from_the_pull_requests_head() {
        let own = own_branch("autopilot.review/agent", "nturn_1");
        assert_eq!(own, "review/nturn_1");
        let lease = own_branch_lease("repo_1", &own, "ws/feature", "https://github.com/acme/app.git", json!("sealed"));
        assert_eq!((&lease["branch"], &lease["baseBranch"], &lease["expectedHead"]), (&json!("review/nturn_1"), &json!("ws/feature"), &Value::Null));
        assert_eq!(own_branch("", "nturn_2"), "turn/nturn_2");
    }
}
