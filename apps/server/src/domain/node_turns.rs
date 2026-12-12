//! A plugin node's turns: queueing, leasing, fencing, completion and recovery.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use autopilot_contracts::js;
use regex::Regex;
use autopilot_contracts::chat::{ChatSurface, AGENT_TURN_TYPES};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::ids::new_id;
use crate::domain::lease_fence::Fence;
use crate::domain::store::append_chat;
use crate::plugin_host::PluginHost;

fn text(input: &Value, name: &str) -> String {
    input.get(name).and_then(Value::as_str).unwrap_or_default().trim().to_string()
}

fn optional(input: &Value, name: &str) -> Option<String> {
    Some(text(input, name)).filter(|value| !value.is_empty())
}

/// Refuses a turn that names another project's workstream or ticket; the answer is the turn's id.
pub async fn enqueue_on_harness(db: &PgPool, mut turn: Value, harness: crate::domain::task_worker::NodeTurnHarness) -> Result<String, String> {
    turn["adapter"] = Value::String(harness.adapter);
    // Never silent: a fallback is stated on the turn itself, which its run and the user read.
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
    let queued = enqueue_node_turn(db, &turn).await?;
    Ok(queued["id"].as_str().unwrap_or_default().to_string())
}

pub async fn enqueue_node_turn(db: &PgPool, input: &Value) -> Result<Value, String> {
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
    let exists = |sql: &'static str, id: String, project: String| async move {
        sqlx::query_scalar::<_, String>(sql).bind(id).bind(project).fetch_optional(db).await
    };
    let project: Option<String> =
        sqlx::query_scalar("select id from projects where id = $1").bind(&project_id).fetch_optional(db).await.map_err(fail)?;
    if project.is_none() {
        return Err("That project does not exist.".into());
    }
    let workstream_id = optional(input, "workstreamId");
    if let Some(id) = &workstream_id {
        if exists("select id from workstreams where id = $1 and project_id = $2", id.clone(), project_id.clone()).await.map_err(fail)?.is_none() {
            return Err("That workstream is not in this project.".into());
        }
    }
    let project_task_id = optional(input, "projectTaskId");
    if let Some(id) = &project_task_id {
        if exists("select id from project_tasks where id = $1 and project_id = $2", id.clone(), project_id.clone()).await.map_err(fail)?.is_none() {
            return Err("That ticket is not in this project.".into());
        }
    }
    let id = new_id("nturn");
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
    .execute(db)
    .await
    .map_err(fail)?;
    crate::domain::workstream_steps::open_step(db, &id).await;
    Ok(json!({ "id": id }))
}

pub struct Candidate {
    pub id: String,
    pub adapter: String,
    pub agent: String,
    pub workstream_id: Option<String>,
}

/// The 20 oldest queued turns, and the workstreams a turn in flight already holds.
pub async fn candidates(db: &PgPool) -> sqlx::Result<(Vec<Candidate>, HashSet<String>)> {
    let rows = sqlx::query("select id, adapter, agent, workstream_id from node_turns where status = 'queued' order by created_at asc limit 20")
        .fetch_all(db)
        .await?;
    let mut queued = Vec::with_capacity(rows.len());
    for row in rows {
        queued.push(Candidate { id: row.try_get("id")?, adapter: row.try_get("adapter")?, agent: row.try_get("agent")?, workstream_id: row.try_get("workstream_id")? });
    }
    if queued.is_empty() {
        return Ok((queued, HashSet::new()));
    }
    let busy = sqlx::query_scalar("select workstream_id from node_turns where status in ('leased','running') and workstream_id is not null")
        .fetch_all(db)
        .await?
        .into_iter()
        .collect();
    Ok((queued, busy))
}

/// Whether the hub claimed the turn before refusing it (it holds a lease id).
pub async fn was_claimed(db: &PgPool, id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>("select lease_id is not null from node_turns where id = $1").bind(id).fetch_optional(db).await?.unwrap_or(false))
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
    /// The step workstream it is listed in (`workstream_steps`), which keeps its agent events.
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

/// `None` means the lease message is stale.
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

/// Agent events are kept on the step workstream so the Engineering view shows them; the harness session is kept so a later turn can resume it.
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

/// An event that does not parse, or a write that fails, is logged and dropped: the transcript never stops the turn.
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

/// Status, error, summary and output.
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

/// A handler that fails does not unfinish the turn; true when this call ended it.
pub async fn finish(db: &PgPool, host: &PluginHost, turn: &NodeTurn, status: &str, error: Option<&str>, summary: Option<&str>, output: &Value) -> sqlx::Result<bool> {
    let stored = (!output.is_null()).then(|| output.clone());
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
    .bind(stored)
    .fetch_optional(db)
    .await?;
    if ended.is_none() {
        return Ok(false);
    }
    crate::domain::workstream_steps::step_moved(db, &turn.id, status, if status == "completed" { summary } else { error }).await;
    let denied: Option<Value> = sqlx::query_scalar("select access_denied from node_turns where id = $1").bind(&turn.id).fetch_optional(db).await?;
    let result = json!({
        "turnId": turn.id,
        "accessDenied": denied.unwrap_or_else(|| json!([])),
        "projectId": turn.project_id,
        "agent": turn.agent,
        "workstreamId": turn.workstream_id,
        "status": status,
        "summary": summary,
        "error": error,
        "output": output,
    });
    if host.handles_turns(&turn.agent) {
        if let Err(err) = host.turns_result(&turn.agent, result).await {
            eprintln!("[server] the {} turn handler failed: {}", turn.agent, err.message);
        }
    }
    Ok(true)
}

/// A turn of these containers asks before each tool call with its own token and may only read; the text is what a refused call tells the model.
pub fn read_only_refusal(agent: &str) -> Option<&'static str> {
    use autopilot_contracts::tool_approval::{DISCOVERY_ACCESS_REFUSAL, REVIEW_ACCESS_REFUSAL};
    match agent {
        crate::plugins::review::REVIEW_AGENT => Some(REVIEW_ACCESS_REFUSAL),
        crate::plugins::discovery_assess::DISCOVERY_AGENT => Some(DISCOVERY_ACCESS_REFUSAL),
        _ => None,
    }
}

/// The running turn a tool token belongs to: its id, project and container.
pub async fn running_turn_for_token(db: &PgPool, token: &str) -> sqlx::Result<Option<(String, String, String)>> {
    if token.is_empty() {
        return Ok(None);
    }
    sqlx::query_as("select id, project_id, agent from node_turns where tool_token = $1 and status = 'running' order by created_at desc limit 1").bind(token).fetch_optional(db).await
}

/// Remember a call the turn was refused, for the verdict that reads it.
pub async fn record_access_denied(db: &PgPool, turn_id: &str, call: &str) -> sqlx::Result<()> {
    sqlx::query("update node_turns set access_denied = access_denied || to_jsonb($2::text) where id = $1").bind(turn_id).bind(call).execute(db).await?;
    Ok(())
}

async fn turns_where(db: &PgPool, condition: &str) -> sqlx::Result<Vec<NodeTurn>> {
    sqlx::query(&format!("select {TURN_COLUMNS} from node_turns where {condition}")).fetch_all(db).await?.iter().map(node_turn).collect()
}

/// Returns the runtimes whose slots they freed.
pub async fn expire(db: &PgPool, host: &PluginHost) -> sqlx::Result<Vec<String>> {
    let mut freed = Vec::new();
    for turn in turns_where(db, "status = 'running' and lease_expires_at < now()").await? {
        if finish(db, host, &turn, "failed", Some("The lease ran out before the turn finished."), None, &Value::Null).await? {
            freed.extend(turn.runtime_id);
        }
    }
    Ok(freed)
}

/// `condition` is an SQL `where` over `node_turns` with `$1` bound to `bind`; returns the ids of the turns this ended.
pub async fn cancel_where(db: &PgPool, host: &PluginHost, hub: Option<&crate::domain::worker_hub::WorkerHub>, condition: &str, bind: &str, reason: &str) -> sqlx::Result<Vec<String>> {
    let turns: Vec<NodeTurn> = sqlx::query(&format!("select {TURN_COLUMNS} from node_turns where status in ('queued','leased','running') and ({condition})"))
        .bind(bind)
        .fetch_all(db)
        .await?
        .iter()
        .map(node_turn)
        .collect::<sqlx::Result<_>>()?;
    let mut ended = Vec::new();
    for turn in turns {
        if finish(db, host, &turn, "cancelled", Some(reason), None, &Value::Null).await? {
            if let (Some(hub), Some(runtime_id)) = (hub, turn.runtime_id.as_deref()) {
                hub.cancel_turn(runtime_id, &turn.id);
            }
            ended.push(turn.id);
        }
    }
    Ok(ended)
}

/// At boot: no worker can still be running a turn the previous process leased.
pub async fn recover(db: &PgPool, host: &PluginHost) -> sqlx::Result<usize> {
    let turns = turns_where(db, "status in ('leased','running')").await?;
    for turn in &turns {
        finish(db, host, turn, "failed", Some("The platform restarted while this turn was in flight."), None, &Value::Null).await?;
    }
    Ok(turns.len())
}

fn instructions_of(value: Option<&Value>) -> Vec<String> {
    let parsed = value.map(crate::db::stored_json).unwrap_or(Value::Null);
    parsed.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|line| !js::trim(line).is_empty()).map(str::to_string).collect()
}

async fn fail_claim(db: &PgPool, host: &PluginHost, turn: &serde_json::Map<String, Value>, error: &str) -> sqlx::Result<()> {
    let turn = NodeTurn {
        id: turn.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
        project_id: turn.get("project_id").and_then(Value::as_str).unwrap_or_default().to_string(),
        agent: turn.get("agent").and_then(Value::as_str).unwrap_or_default().to_string(),
        workstream_id: turn.get("workstream_id").and_then(Value::as_str).map(str::to_string),
        runtime_id: turn.get("runtime_id").and_then(Value::as_str).map(str::to_string),
        step_workstream_id: turn.get("step_workstream_id").and_then(Value::as_str).map(str::to_string),
    };
    finish(db, host, &turn, "failed", Some(error), None, &Value::Null).await.map(drop)
}

#[derive(Clone, Copy)]
pub struct Reaches {
    pub git: bool,
    pub forge_workspace: bool,
}

/// A workstream's branch, base, head, workspace mode, readiness, repository and remote.
type CheckoutRow = (String, String, Option<String>, Option<String>, Option<bool>, Option<String>, Option<String>);

/// `None` when the runtime cannot fetch from the forge, the branch does not live on one, or no credential can be sealed to the runtime.
async fn workstream_checkout(db: &PgPool, host: &PluginHost, runtime_id: &str, reaches: Reaches, workstream_id: &str) -> anyhow::Result<Option<(Value, String, String, String)>> {
    use crate::domain::forge_workspace::{fixed_workspace_mode, FORGE_ACCESS_PATH};
    if !reaches.git || !reaches.forge_workspace {
        return Ok(None);
    }
    let row: Option<CheckoutRow> = sqlx::query_as(
        "select w.branch, w.base_branch, w.head_sha, w.workspace_mode, w.repo_ready, w.repo_id, r.remote_url
           from workstreams w join repos r on r.id = w.repo_id where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let Some((branch, base, head, mode, ready, Some(repo_id), Some(url))) = row else { return Ok(None) };
    if fixed_workspace_mode(mode.as_deref(), ready) != Some("forge") || url.trim().is_empty() {
        return Ok(None);
    }
    let key: Option<Option<String>> = sqlx::query_scalar("select public_key from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    let access = host.sealed_forge_access(&url, key.flatten().as_deref().filter(|key| !key.is_empty())).await;
    if access.is_null() {
        return Ok(None);
    }
    let note = format!(
        "Working directory: a checkout of {url} on the branch {branch} under review (base {base}), the same checkout the engineer worked in. You have read access only: read and run what you need to check the change, such as the code, the tests and the CI results through the forge's command line when it is installed, but never edit, commit, push or merge. The platform posts your comments and merges."
    );
    let git = json!({
        "mode": "forge", "repoId": repo_id, "branch": branch, "baseBranch": base, "expectedHead": head.filter(|head| !head.is_empty()),
        "forge": { "url": url, "access": access, "refreshUrl": FORGE_ACCESS_PATH },
    });
    Ok(Some((git, branch, base, note)))
}

/// A discovery turn reads every repository of the project: each cloned at its default branch into the workspace. Err names the first repository that cannot be provided.
async fn discovery_repositories(db: &PgPool, host: &PluginHost, runtime_id: &str, project_id: &str) -> anyhow::Result<Result<(Vec<Value>, String), String>> {
    use crate::plugins::discovery::repository_unavailable;
    let rows: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("select name, remote_url, default_branch from repos where project_id = $1 order by sort_order asc, created_at asc").bind(project_id).fetch_all(db).await?;
    let key: Option<Option<String>> = sqlx::query_scalar("select public_key from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    let key = key.flatten().filter(|key| !key.is_empty());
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
        "Working directory: the project's repositories are already checked out here at their default branch, read only, in these folders. Read the code from them; do not clone or fetch.\n{}",
        lines.join("\n")
    );
    Ok(Ok((repositories, note)))
}

/// `NodeTurnSource.claimTurn`: lease the queued turn dispatch chose for this
/// runtime (its account, credential, billing and frame), or `None` when it
/// waits or failed.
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
    .fetch_optional(db)
    .await?;
    let Some(epoch) = epoch else { return Ok(None) };
    crate::domain::workstream_steps::step_moved(db, turn_id, "running", None).await;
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
        let checkout = match (&workstream_id, wants_checkout) {
            (Some(workstream_id), true) => workstream_checkout(db, host, runtime_id, reaches, workstream_id).await?,
            _ => None,
        };
        let workspace = match (&workstream_id, harness_resume) {
            (Some(workstream_id), true) => data_dir.join("node-turns").join(workstream_id).join("session"),
            _ => data_dir.join("node-turns").join(turn_id),
        };
        let public_key: Option<Option<String>> = sqlx::query_scalar("select public_key from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
        let project_id = turn.get("project_id").and_then(Value::as_str);
        let mcp = crate::domain::project_mcps::lease_project_mcp(db, project_id, &[adapter.as_str()], public_key.flatten().as_deref()).await?;
        let mut lease = serde_json::Map::new();
        lease.insert("type".into(), json!("lease"));
        if let Some(mcp) = mcp {
            lease.insert("mcp".into(), mcp);
        }
        let mut chat_block = serde_json::to_value(&chat)?;
        if wants_checkout && checkout.is_none() {
            // No checkout could be prepared on this computer: the turn works from what its objective carries.
            chat_block["workspace"] = json!("scratch");
        }
        lease.insert("chat".into(), chat_block);
        lease.insert("leaseId".into(), json!(lease_id));
        lease.insert("epoch".into(), json!(epoch));
        lease.insert("runId".into(), json!(turn_id));
        lease.insert("workstreamId".into(), json!(workstream_id.clone().unwrap_or_else(|| turn_id.to_string())));
        lease.insert("adapter".into(), json!(adapter));
        lease.insert("model".into(), json!(field("model")));
        lease.insert("profile".into(), profile.clone().unwrap_or(Value::Null));
        lease.insert("credential".into(), if billing["mode"] == "subscription" { Value::Null } else { delivered.credential.clone() });
        lease.insert("billing".into(), billing);
        if let Some(broker) = broker {
            lease.insert("broker".into(), broker);
        }
        lease.insert("resumeSessionId".into(), json!(resume));
        // Nobody answers for a turn, so the control plane decides each call from the read-only rules.
        if read_only_refusal(&field("agent")).is_some() {
            let tool_token = crate::domain::ids::random_uuid();
            sqlx::query("update node_turns set tool_token = $2, access_denied = '[]'::jsonb where id = $1").bind(turn_id).bind(&tool_token).execute(db).await?;
            let approval_url = format!("{public_url}{}", crate::domain::tools::TOOL_APPROVAL_PATH);
            lease.insert("tools".into(), json!({ "openChangeUrl": null, "imageUrl": "", "approvalUrl": approval_url, "token": tool_token }));
        }
        let mut objective = match &checkout {
            Some((.., note)) => format!("{note}\n\n{}", field("objective")),
            None => field("objective"),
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
                lease.insert("readOnly".into(), json!(true));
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
