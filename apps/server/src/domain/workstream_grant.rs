//! Preparing a `mirror` workstream's repository (a clone that can take minutes) runs in the background and wakes dispatch when done.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use anyhow::Result;
use autopilot_contracts::credential_files::CREDENTIAL_FILE_TOOL;
use autopilot_contracts::credential_broker::{profile_billing_mode, project_billing_mode};
use autopilot_contracts::project_mcps::project_mcp_agent;
use autopilot_contracts::stream::chat_hint;
use autopilot_contracts::views::{project_harness_policy, WorkstreamKind};
use autopilot_contracts::workstream_permissions::{PermissionAccess, PermissionArea};
use autopilot_contracts::virtual_desktop::project_virtual_desktop;
use autopilot_contracts::worker_protocol::{lease_chat, LeaseChat, LeaseChatOptions, LeaseToolUrls};
use autopilot_contracts::chat::{ChatSession, ChatSurface, ChatWorkspace};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};

use crate::domain::app_settings::effective_configuration;
use crate::domain::attachments::{attachment_metadata, attachment_payloads, run_input_attachment_ids};
use crate::domain::credential_broker::{issue_broker_capability, resolve_billing, ResolveBillingInput};
use crate::domain::design_handoff::build_worker_kickoff_task;
use crate::domain::discovery::prepare_discovery_run;
use crate::domain::forge_workspace::{
    decide_unpushed_claim, decide_workspace_claim, fixed_workspace_mode, unpushed_refused_wait_reason, unpushed_wait_reason,
    workspace_wait_reason, WorkspaceClaim, WorkspaceClaimInput, FORGE_ACCESS_PATH,
};
use crate::domain::harness_credentials::{lease_credential_for, runtime_vault_access_ok};
use crate::domain::harness_profiles::profile_payload;
use crate::domain::harness_resolver::{check_harness_access, open_shell_available, queued_without_account, OPENSHELL_UNAVAILABLE};
use crate::domain::harness_session::resume_session_id;
use crate::domain::ids::{new_id, random_uuid};
use crate::domain::investigations::investigate_prompt;
use crate::domain::lease_fence::{park_run, LEASE_TTL};
use crate::domain::memory::{get_or_create_injection, select_for_task, InjectionInput};
use crate::domain::project_mcps::lease_project_mcp;
use crate::domain::project_services;
use crate::domain::project_playbook::{playbook_prompt, playbook_record_prompt, playbook_records, project_playbook};
use crate::domain::project_vault::{lease_project_files, local_seed_for};
use crate::domain::projector::lock_workstream;
use crate::domain::providers::remote_host;
use crate::domain::repeat_report::prepare_investigation_run;
use crate::domain::repo_manager::{base_ref_for, delete_ref, has_ref, home_path, mirror_path, rev_parse, Mirrors, GIT_NETWORK_TIMEOUT_MS};
use crate::domain::repo_switch::{project_repos, repo_switch_offered, repo_switch_prompt};
use crate::domain::run_checkpoint::{read_run_checkpoint, record_run_recovery, safe_point_of, save_run_checkpoint, CheckpointIdentity, RunIdentity, MAX_RUN_RECOVERIES};
use crate::domain::run_context_snapshot::{capture_run_context_snapshot, RunContextInput, RunContextRepository};
use crate::domain::run_task_snapshot::{capture_run_task_snapshot, ticket_brief_prompt};
use crate::domain::store::append_workstream;
use crate::domain::agent_threads::QUESTION_RUN_MODE;
use crate::domain::tools::{pin_lease_tools, resolve_lease_tool_grants, LeaseToolInput, ResolvedLeaseTools, TOOL_APPROVAL_PATH};
use crate::domain::workstream_transcript::{workstream_transcript, TRANSCRIPT_CHARS};
use crate::domain::virtual_desktop::desktop_prompt;
use crate::domain::worker_hub::{RunContext, WorkerHub};
use crate::domain::workstream_brief::run_kickoff_brief;
use crate::stream::publish;

/// `dispatch.rs` selects from the same rows.
const CLAIM_CANDIDATES: &str = "select r.*, w.branch as ws_branch, w.base_branch as ws_base, w.id as ws_id,
        w.repo_id as ws_repo_id, w.project_id as ws_project_id, w.repo_ready, w.workspace_mode, w.unpushed_runtime_id, w.unpushed_refused, w.required_runtime_id,
        w.project_task_id as ws_project_task_id, t.title as task_title,
        t.objective as task_objective, t.risk as task_risk, t.routing as task_routing
   from runs r
   join workstreams w on w.id = r.workstream_id
   join tasks t on t.id = r.task_id
  where r.status in ('queued','recovering')";

/// Why a queued run waits when its repository's vault files cannot be opened by the connected computers.
pub const PROJECT_VAULT_WAIT: &str =
    "This repository has project vault files, and no connected computer can open the vault yet. Approve the computer in Settings and rewrap the vault, and the run starts.";

pub struct ClaimOptions<'a> {
    pub runtime_id: &'a str,
    /// The `git` transport: the worker fetches its own checkout.
    pub git: bool,
    pub forge_workspace: bool,
    pub fleet_forge: bool,
    pub fleet_mirror: bool,
    /// Why Docker does not work on this computer; such a computer runs no project's services.
    pub docker_problem: Option<&'a str>,
    /// A connected computer that takes leases has working Docker.
    pub fleet_docker: bool,
    pub incarnation: Option<&'a str>,
}

/// Runs being granted now, so two passes never validate and grant one candidate.
static IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

type Row = Map<String, Value>;

fn text(row: &Row, key: &str) -> Option<String> {
    match row.get(key)? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn text_or(row: &Row, key: &str, fallback: &str) -> String {
    text(row, key).unwrap_or_else(|| fallback.to_string())
}

fn id(row: &Row, key: &str) -> Option<String> {
    text(row, key).filter(|value| !value.is_empty())
}

async fn row_of(db: &PgPool, sql: &str, bind: &str) -> sqlx::Result<Option<Row>> {
    let value: Option<Value> = sqlx::query_scalar(&format!("select to_jsonb(x) from ({sql}) x")).bind(bind).fetch_optional(db).await?;
    Ok(value.and_then(|value| match value {
        Value::Object(map) => Some(map),
        _ => None,
    }))
}

/// Why a grant failed: a design-gated ticket without its design is a named state, anything else a lease fault.
enum GrantError {
    DesignMissing { message: String, code: String },
    Failed(String),
}

impl From<anyhow::Error> for GrantError {
    fn from(err: anyhow::Error) -> Self {
        GrantError::Failed(err.to_string())
    }
}

impl From<sqlx::Error> for GrantError {
    fn from(err: sqlx::Error) -> Self {
        GrantError::Failed(err.to_string())
    }
}

fn fail(message: impl Into<String>) -> GrantError {
    GrantError::Failed(message.into())
}

/// A granted lease's frame is returned to send; the workstream's chat hears about it.
pub async fn claim_run(hub: &WorkerHub, options: &ClaimOptions<'_>, run_id: &str) -> Result<Option<Value>> {
    let context = hub.run_context();
    let db = hub.db();
    let Some(run) = row_of(db, &format!("{CLAIM_CANDIDATES} and r.id = $1"), run_id).await? else { return Ok(None) };
    if !IN_FLIGHT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(run_id.to_string()) {
        return Ok(None);
    }
    let claimed = claim_candidate(hub, context, options, &run).await;
    IN_FLIGHT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(run_id);
    let lease = claimed?;
    if let Some(lease) = &lease {
        let workstream_id = lease["workstreamId"].as_str().unwrap_or_default();
        publish(&mut *db.acquire().await?, &chat_hint("workstream", workstream_id)).await?;
    }
    Ok(lease)
}

/// A run that cannot be leased at all fails.
async fn claim_candidate(hub: &WorkerHub, context: &RunContext, options: &ClaimOptions<'_>, run: &Row) -> Result<Option<Value>> {
    let db = hub.db();
    let run_id = text_or(run, "id", "");
    let workstream_id = text_or(run, "workstream_id", "");
    if text(run, "status").as_deref() == Some("recovering") {
        let checkpoint = read_run_checkpoint(&mut *db.acquire().await?, &run_id).await?;
        if let Some(checkpoint) = checkpoint.filter(|checkpoint| checkpoint.recoveries >= MAX_RUN_RECOVERIES) {
            if checkpoint.parked_reason.is_none() {
                park_run(db, &identity(run), &checkpoint, "automatic recovery is exhausted").await?;
            }
            return Ok(None);
        }
    }
    let outcome = async {
        // A question reads the conversation only, so nothing about the branch, the vault or the workspace can hold it back.
        if text(run, "mode").as_deref() == Some(QUESTION_RUN_MODE) {
            let resolved = lease_credential_for(db, options.runtime_id, id(run, "profile_id").as_deref()).await?;
            if !resolved.ok {
                return Ok(None);
            }
            return grant(hub, context, options, run, resolved.credential.clone(), "scratch").await.map(Some);
        }
        let holder = id(run, "unpushed_runtime_id");
        if !decide_unpushed_claim(holder.as_deref(), options.runtime_id) {
            let computer = sqlx::query("select name, status from runtimes where id = $1").bind(&holder).fetch_optional(db).await?;
            let name = computer.as_ref().and_then(|row| row.try_get::<Option<String>, _>("name").ok().flatten());
            let online = computer.as_ref().and_then(|row| row.try_get::<Option<String>, _>("status").ok().flatten()).as_deref() == Some("online");
            note_waiting(db, run, Some(&unpushed_wait_reason(&name.unwrap_or_else(|| holder.clone().unwrap_or_default()), online))).await?;
            return Ok(None);
        }
        if let (Some(holder), Some(refused)) = (&holder, id(run, "unpushed_refused")) {
            let name: Option<Option<String>> = sqlx::query_scalar("select name from runtimes where id = $1").bind(holder).fetch_optional(db).await?;
            note_waiting(db, run, Some(&unpushed_refused_wait_reason(&name.flatten().unwrap_or_else(|| holder.clone()), &refused))).await?;
            return Ok(None);
        }
        // A run limited to one computer (it needs a login or tool only that computer has) waits for it.
        if let Some(required) = id(run, "required_runtime_id").filter(|required| required != options.runtime_id) {
            let name: Option<Option<String>> = sqlx::query_scalar("select name from runtimes where id = $1").bind(&required).fetch_optional(db).await?;
            note_waiting(db, run, Some(&format!("Waiting for {}: this workstream needs something only that computer has", name.flatten().unwrap_or(required)))).await?;
            return Ok(None);
        }
        if let Some(problem) = options.docker_problem.filter(|_| id(run, "ws_repo_id").is_some()) {
            if project_services::declares_services(db, &id(run, "ws_project_id").unwrap_or_default()).await? {
                let reason = if options.fleet_docker { None } else { Some(docker_wait_reason(&runtime_name(db, options.runtime_id).await?, problem)) };
                note_waiting(db, run, reason.as_deref()).await?;
                return Ok(None);
            }
        }
        let profile_id = id(run, "profile_id");
        let resolved = lease_credential_for(db, options.runtime_id, profile_id.as_deref()).await?;
        if !resolved.ok {
            return Ok(None);
        }
        let repo_id = id(run, "ws_repo_id").unwrap_or_default();
        if !repo_id.is_empty() && options.git && !can_open_project_files(db, options.runtime_id, &repo_id).await? {
            note_waiting(db, run, Some(PROJECT_VAULT_WAIT)).await?;
            return Ok(None);
        }
        let (forge_provider, forge_credential) =
            if repo_id.is_empty() { (false, false) } else { forge_access(db, context, options, &repo_id).await? };
        let claim = decide_workspace_claim(&WorkspaceClaimInput {
            fixed: fixed_workspace_mode(text(run, "workspace_mode").as_deref(), run.get("repo_ready").and_then(Value::as_bool)),
            git_transport: options.git,
            forge_workspace: options.forge_workspace,
            forge_provider,
            forge_credential,
        });
        let mode = match claim {
            WorkspaceClaim::Skip(skip) => {
                let fleet_has = if skip == "forge" { options.fleet_forge } else { options.fleet_mirror };
                note_waiting(db, run, if fleet_has { None } else { Some(workspace_wait_reason(skip)) }).await?;
                return Ok(None);
            }
            WorkspaceClaim::Mode(mode) => mode,
        };
        let mut tx = db.begin().await?;
        lock_workstream(&mut tx, &workstream_id).await?;
        let current: Option<Option<String>> =
            sqlx::query_scalar("select workspace_mode from workstreams where id = $1").bind(&workstream_id).fetch_optional(&mut *tx).await?;
        if current.flatten().is_none() {
            append_workstream(&mut tx, &workstream_id, &[("workstream.workspace.chosen", json!({ "mode": mode }))], "system").await?;
        }
        tx.commit().await?;
        if mode == "mirror" && run.get("repo_ready") != Some(&Value::Bool(true)) {
            hub.prepare_workstream(&workstream_id);
            return Ok(None);
        }
        grant(hub, context, options, run, resolved.credential.clone(), mode).await.map(Some)
    }
    .await;
    match outcome {
        Ok(lease) => Ok(lease),
        Err(err) => {
            sqlx::query("update leases set status = 'expired' where run_id = $1 and status = 'active'").bind(&run_id).execute(db).await?;
            match err {
                GrantError::DesignMissing { message, code } => fail_unleased_run(db, run, &message, &message, Some(&code)).await?,
                GrantError::Failed(message) => fail_unleased_run(db, run, &message, &format!("lease failed: {message}"), None).await?,
            }
            Ok(None)
        }
    }
}

fn identity(run: &Row) -> RunIdentity {
    RunIdentity {
        id: text_or(run, "id", ""),
        workstream_id: text_or(run, "workstream_id", ""),
        branch: text(run, "branch"),
        worktree_path: text(run, "worktree_path"),
        base_sha: text(run, "base_sha"),
    }
}

/// Fail a run that never reached a worker, and say why on its workstream.
pub async fn fail_unleased_run(db: &PgPool, run: &Row, error: &str, shown: &str, code: Option<&str>) -> Result<()> {
    let workstream_id = text_or(run, "workstream_id", "");
    let run_id = text_or(run, "id", "");
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, &workstream_id).await?;
    let failed: Option<String> = sqlx::query_scalar(
        "update runs set error = $2, error_code = $3, finished_at = now()
          where id = $1 and status not in ('completed','failed','cancelled') returning id",
    )
    .bind(&run_id)
    .bind(error)
    .bind(code)
    .fetch_optional(&mut *tx)
    .await?;
    if failed.is_some() {
        append_workstream(&mut tx, &workstream_id, &[("run.failed", json!({ "runId": run_id, "error": shown }))], "system").await?;
    }
    tx.commit().await?;
    Ok(())
}

/// A `None` reason means it can be leased again; the chat hears it when that is news.
/// Why a run of a project with services waits when no connected computer has working Docker.
pub fn docker_wait_reason(computer: &str, problem: &str) -> String {
    format!("Waiting for a computer with working Docker: this project's services run in it. {computer}: {problem}")
}

async fn runtime_name(db: &PgPool, runtime_id: &str) -> Result<String, GrantError> {
    let name: Option<Option<String>> = sqlx::query_scalar("select name from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    Ok(name.flatten().filter(|name| !name.is_empty()).unwrap_or_else(|| runtime_id.to_owned()))
}

async fn note_waiting(db: &PgPool, run: &Row, reason: Option<&str>) -> Result<(), GrantError> {
    let mut tx = db.begin().await?;
    let changed: Option<String> =
        sqlx::query_scalar("update runs set waiting = $2 where id = $1 and status = 'queued' and waiting is distinct from $2 returning id")
            .bind(text_or(run, "id", ""))
            .bind(reason)
            .fetch_optional(&mut *tx)
            .await?;
    if changed.is_some() {
        publish(&mut tx, &chat_hint("workstream", &text_or(run, "workstream_id", ""))).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// False when the repository has vault files this runtime could not decrypt.
async fn can_open_project_files(db: &PgPool, runtime_id: &str, repo_id: &str) -> Result<bool, GrantError> {
    let stored: Option<i32> = sqlx::query_scalar("select 1 from project_vault_files where repo_id = $1 limit 1").bind(repo_id).fetch_optional(db).await?;
    Ok(stored.is_none() || runtime_vault_access_ok(db, runtime_id).await?)
}

/// Whether a runtime that pushes to forges could work on this repository from its forge.
async fn forge_access(db: &PgPool, context: &RunContext, options: &ClaimOptions<'_>, repo_id: &str) -> Result<(bool, bool), GrantError> {
    if !options.git || !options.forge_workspace {
        return Ok((false, false));
    }
    let repo = row_of(db, "select remote_url, provider from repos where id = $1", repo_id).await?.unwrap_or_default();
    let Some(forge) = forge_remote(db, context, options.runtime_id, text(&repo, "remote_url").as_deref()).await? else { return Ok((false, false)) };
    let url = forge["url"].as_str().unwrap_or_default().to_string();
    let (provider_id, _) = provider(context, Some(&url), id(&repo, "provider").as_deref());
    Ok((provider_id != crate::domain::providers::LOCAL_PROVIDER, !forge["access"].is_null()))
}

fn provider(context: &RunContext, remote_url: Option<&str>, explicit: Option<&str>) -> (String, String) {
    let provider = context.plugin_host.provider_for_remote(remote_url, explicit);
    (provider.id().to_string(), provider.label().to_string())
}

/// Null `access` without a key or credential; `None` when the repository has no network remote.
async fn forge_remote(db: &PgPool, context: &RunContext, runtime_id: &str, remote_url: Option<&str>) -> Result<Option<Value>, GrantError> {
    let url = remote_url.map(str::trim).unwrap_or_default();
    if url.is_empty() || remote_host(Some(url)).is_none() {
        return Ok(None);
    }
    let public_key: Option<Option<String>> = sqlx::query_scalar("select public_key from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    let public_key = public_key.flatten().filter(|key| !key.is_empty());
    let access = context.plugin_host.sealed_forge_access(url, public_key.as_deref()).await;
    Ok(Some(json!({ "url": url, "access": access, "refreshUrl": FORGE_ACCESS_PATH })))
}

/// The previous attempt's title when it ended without finishing on its own terms, so its leftovers are kept.
async fn interrupted_attempt(db: &PgPool, workstream_id: &str, run_id: &str) -> Result<Option<String>, GrantError> {
    let previous = sqlx::query(
        "select r.status, r.mode, t.title
           from runs r
           join tasks t on t.id = r.task_id
          where r.workstream_id = $1 and r.id <> $2 and r.status not in ('queued','leased','running')
            and (r.started_at is not null or r.runtime_id is not null or r.status = 'stalled')
          order by r.created_at desc
          limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(db)
    .await?;
    let Some(previous) = previous else { return Ok(None) };
    let mode: Option<String> = previous.try_get("mode")?;
    if mode.as_deref() == Some("conflict_fix") {
        return Ok(None);
    }
    let status: Option<String> = previous.try_get("status")?;
    if !matches!(status.as_deref(), Some("stalled" | "failed" | "cancelled")) {
        return Ok(None);
    }
    Ok(Some(previous.try_get::<Option<String>, _>("title")?.unwrap_or_else(|| "previous attempt".into())))
}

async fn project_configuration(db: &PgPool, workstream_id: &str) -> Result<Value, GrantError> {
    let stored: Option<Option<Value>> =
        sqlx::query_scalar("select p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1")
            .bind(workstream_id)
            .fetch_optional(db)
            .await?;
    Ok(Value::Object(effective_configuration(db, &stored.flatten().unwrap_or(Value::Null)).await?))
}

/// The harness may have been unassigned or its account deleted while the run waited.
async fn assert_still_runnable(db: &PgPool, run: &Row) -> Result<(), GrantError> {
    let configuration = project_configuration(db, &text_or(run, "workstream_id", "")).await?;
    let adapter = text_or(run, "adapter", "");
    let profile_id = id(run, "profile_id");
    let accounts = crate::domain::accounts::configured(db).await?;
    let access = check_harness_access(db, &project_harness_policy(&configuration), &adapter, profile_id.as_deref(), &accounts)
        .await?
        .map_err(fail)?;
    if profile_id.is_none() && access.profile_id.is_some() {
        return Err(fail(queued_without_account(&adapter)));
    }
    if access.sandbox_requested {
        let online: Vec<Option<Value>> = sqlx::query_scalar("select capabilities from runtimes where status = 'online'").fetch_all(db).await?;
        let capabilities: Vec<Value> = online.into_iter().map(|value| value.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null)).collect();
        if !open_shell_available(&capabilities) {
            return Err(fail(OPENSHELL_UNAVAILABLE));
        }
    }
    Ok(())
}

/// A question's chat: a scratch directory, no tools and no prompt parts (a worktree's rules do not apply), and no resumed session.
fn question_chat(chat: LeaseChat) -> LeaseChat {
    LeaseChat { prompt_parts: Vec::new(), tool_grants: Vec::new(), instructions: None, workspace: ChatWorkspace::Scratch, session: Some(ChatSession::None), context_file: None, output: None, ..chat }
}

/// What a question is answered from: the workstream's conversation, which outlives its branch.
async fn question_transcript(db: &PgPool, workstream_id: &str) -> sqlx::Result<String> {
    let transcript = workstream_transcript(db, workstream_id, TRANSCRIPT_CHARS).await?;
    Ok(if transcript.is_empty() {
        "\n\n## This workstream's conversation\n\nNothing was said in it yet.".to_string()
    } else {
        format!("\n\n## This workstream's conversation (oldest first)\n\n{transcript}")
    })
}

fn last_lines(message: &str) -> String {
    let lines: Vec<&str> = message.split('\n').collect();
    lines[lines.len().saturating_sub(3)..].join(" ")
}

fn truncate_120(text: &str) -> String {
    autopilot_contracts::js::truncate(text, 120)
}

/// The `git` block for a worker that cannot see the mirror.
async fn git_lease(
    hub: &WorkerHub,
    context: &RunContext,
    runtime_id: &str,
    run: &Row,
    repo: &Row,
    branch: &str,
    keep: Option<&str>,
) -> Result<Value, GrantError> {
    let db = hub.db();
    let repo_id = text_or(repo, "id", "");
    let mirror = mirror_path(&context.data_dir, &repo_id);
    let base_branch = text_or(run, "ws_base", "main");
    let remote_url = text(repo, "remote_url").filter(|url| !url.is_empty());
    if text(run, "mode").as_deref() == Some("conflict_fix") {
        if let Some(remote_url) = &remote_url {
            let _ = mirrors(hub, context).fetch_base(&mirror, remote_url, &base_branch).await;
        }
    }
    let mut base_ref = Value::Null;
    for candidate in [base_ref_for(remote_url.as_deref(), &base_branch), format!("refs/heads/{base_branch}")] {
        if has_ref(&mirror, &candidate).await {
            base_ref = json!(candidate);
            break;
        }
    }
    let push_ref = format!("refs/autopilot/runs/{}", text_or(run, "id", ""));
    delete_ref(&mirror, &push_ref).await;
    let forge = forge_remote(db, context, runtime_id, remote_url.as_deref()).await?;
    let local_seed = local_seed_for(db, runtime_id, &repo_id).await?;
    let head_sha = rev_parse(&mirror, &format!("refs/heads/{branch}")).await.map_err(fail)?;
    let mut lease = json!({
        "url": format!("/api/git/{repo_id}.git"),
        "repoId": repo_id,
        "branch": branch,
        "headSha": head_sha,
        "baseRef": base_ref,
        "pushRef": push_ref,
        "token": random_uuid(),
    });
    if let Some(forge) = forge {
        lease["forge"] = forge;
    }
    if let Some(seed) = local_seed {
        lease["localSeed"] = json!(seed);
    }
    if let Some(keep) = keep {
        lease["keep"] = json!(keep);
    }
    Ok(lease)
}

/// A missing credential fails the lease.
async fn forge_lease(
    db: &PgPool,
    context: &RunContext,
    runtime_id: &str,
    run: &Row,
    repo: &Row,
    (branch, expected_head, keep): (&str, Option<&str>, Option<&str>),
) -> Result<Value, GrantError> {
    let remote_url = text(repo, "remote_url");
    let forge = forge_remote(db, context, runtime_id, remote_url.as_deref()).await?;
    let Some(forge) = forge.filter(|forge| !forge["access"].is_null()) else {
        let (_, label) = provider(context, remote_url.as_deref().filter(|url| !url.is_empty()), id(repo, "provider").as_deref());
        return Err(fail(format!(
            "{branch} lives on {label}, and the control plane has no {label} credential it can hand this computer for {}. Connect {label} with an account that can push to the repository, check the computer is approved, then retry.",
            remote_url.as_deref().unwrap_or("null")
        )));
    };
    let repo_id = text_or(repo, "id", "");
    let local_seed = local_seed_for(db, runtime_id, &repo_id).await?;
    let mut lease = json!({
        "mode": "forge",
        "repoId": repo_id,
        "branch": branch,
        "baseBranch": text_or(run, "ws_base", "main"),
        "expectedHead": expected_head,
        "forge": forge,
    });
    if let Some(seed) = local_seed {
        lease["localSeed"] = json!(seed);
    }
    if let Some(keep) = keep {
        lease["keep"] = json!(keep);
    }
    Ok(lease)
}

fn mirrors<'a>(hub: &'a WorkerHub, context: &'a RunContext) -> Mirrors<'a> {
    Mirrors { db: hub.db(), data_dir: &context.data_dir, hub: Some(hub), network_timeout_ms: GIT_NETWORK_TIMEOUT_MS }
}

async fn grant(hub: &WorkerHub, context: &RunContext, options: &ClaimOptions<'_>, run: &Row, credential: Value, mode: &str) -> Result<Value, GrantError> {
    let db = hub.db();
    let runtime_id = options.runtime_id;
    let base = context.public_url.as_str();
    assert_still_runnable(db, run).await?;
    let run_id = text_or(run, "id", "");
    let ws_id = text_or(run, "workstream_id", "");
    let adapter = text_or(run, "adapter", "");
    let conflict_fix = text(run, "mode").as_deref() == Some("conflict_fix");
    let question = text(run, "mode").as_deref() == Some(QUESTION_RUN_MODE);
    // A question has no branch: the run is not on one, and the forge's copy may be gone.
    let branch = if question { String::new() } else { text_or(run, "ws_branch", "") };
    let base_branch = text_or(run, "ws_base", "main");
    let checkpoint = read_run_checkpoint(&mut *db.acquire().await?, &run_id).await?;
    let recovered = checkpoint.as_ref().is_some_and(|checkpoint| checkpoint.interrupted_since_resumed());

    let mut worktree_path: Option<String> = None;
    let mut base_sha: Option<String> = None;
    let mut run_base_sha: Option<String> = None;
    let mut head_sha: Option<String> = None;
    let mut repo_row: Option<Row> = None;
    let mut keep: Option<String> = None;
    let mut commit_limit_override: Option<String> = None;
    let project = row_of(db, "select * from workstreams where id = $1", &ws_id).await?.unwrap_or_default();
    if let Some(repo_id) = id(&project, "repo_id").filter(|_| !question) {
        if let Some(repo) = row_of(db, "select * from repos where id = $1", &repo_id).await? {
            let interrupted = interrupted_attempt(db, &ws_id, &run_id).await?;
            let approved = crate::domain::commit_limit::claim_override(db, &ws_id, &run_id).await?;
            keep = if recovered {
                Some(truncate_120(&format!("Interrupted: {}", text_or(run, "task_title", "previous attempt"))))
            } else {
                match (&approved, interrupted) {
                    // The refused run's work, committed under its own name this time.
                    (Some((_, subject)), Some(_)) => Some(truncate_120(subject)),
                    (_, interrupted) => interrupted.map(|title| truncate_120(&format!("Interrupted: {title}"))),
                }
            };
            commit_limit_override = approved.map(|(approval_id, _)| approval_id);
            if mode == "forge" {
                base_sha = id(&project, "head_sha");
                run_base_sha = if recovered { id(run, "base_sha") } else { None };
                head_sha = base_sha.clone();
            } else {
                let repo_path = std::path::PathBuf::from(text_or(&repo, "mirror_path", ""));
                let remote_url = text(&repo, "remote_url").filter(|url| !url.is_empty());
                if let Some(remote_url) = &remote_url {
                    match mirrors(hub, context).fetch_base(&repo_path, remote_url, &base_branch).await {
                        Ok((sha, _)) => base_sha = Some(sha),
                        Err(err) => {
                            let detail = last_lines(&err.message());
                            if !options.git {
                                return Err(fail(format!(
                                    "Could not fetch the latest {base_branch} for {}: {detail}. The run did not start from a stale base.",
                                    text_or(&repo, "name", "undefined")
                                )));
                            }
                            let tracking = base_ref_for(Some(remote_url), &base_branch);
                            let reference = if has_ref(&repo_path, &tracking).await { tracking } else { branch.clone() };
                            base_sha = Some(rev_parse(&repo_path, &reference).await.map_err(fail)?);
                        }
                    }
                } else {
                    base_sha = Some(rev_parse(&repo_path, &base_ref_for(None, &base_branch)).await.map_err(fail)?);
                }
                run_base_sha = if recovered { id(run, "base_sha").or_else(|| base_sha.clone()) } else { base_sha.clone() };
                let home = home_path(&context.data_dir, &ws_id);
                mirrors(hub, context).reset_to(&repo_path, &home, &branch, keep.as_deref()).await.map_err(|err| fail(err.message()))?;
                head_sha = rev_parse(&repo_path, &branch).await.ok().or_else(|| base_sha.clone());
                let home_text = home.display().to_string();
                let existing: Option<String> =
                    sqlx::query_scalar("select id from worktrees where run_id = $1 order by created_at asc limit 1").bind(&run_id).fetch_optional(db).await?;
                let recorded_base = run_base_sha.clone().or_else(|| base_sha.clone());
                match existing {
                    Some(existing) => {
                        sqlx::query("update worktrees set path = $2, branch = $3, base_ref = $4, status = 'active' where id = $1")
                            .bind(existing)
                            .bind(&home_text)
                            .bind(&branch)
                            .bind(&recorded_base)
                            .execute(db)
                            .await?;
                    }
                    None => {
                        sqlx::query("insert into worktrees (id, workstream_id, run_id, path, branch, base_ref) values ($1,$2,$3,$4,$5,$6)")
                            .bind(new_id("wt"))
                            .bind(&ws_id)
                            .bind(&run_id)
                            .bind(&home_text)
                            .bind(&branch)
                            .bind(&recorded_base)
                            .execute(db)
                            .await?;
                    }
                }
                worktree_path = Some(home_text);
            }
            repo_row = Some(repo);
        }
    }

    let git_lease = match (&repo_row, mode) {
        (Some(repo), "forge") => Some(forge_lease(db, context, runtime_id, run, repo, (&branch, base_sha.as_deref(), keep.as_deref())).await?),
        (Some(repo), _) if options.git && worktree_path.is_some() => Some(git_lease(hub, context, runtime_id, run, repo, &branch, keep.as_deref()).await?),
        _ => None,
    };
    let shared_forge = match &repo_row {
        Some(repo) if git_lease.is_none() && mode != "forge" && id(repo, "remote_url").is_some() => {
            forge_remote(db, context, runtime_id, text(repo, "remote_url").as_deref()).await?
        }
        _ => None,
    };
    let project_files = match (&git_lease, &repo_row) {
        (Some(_), Some(repo)) => lease_project_files(db, &text_or(repo, "id", "")).await?,
        _ => Vec::new(),
    };
    let public_key: Option<Option<String>> = sqlx::query_scalar("select public_key from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    let public_key = public_key.flatten().filter(|key| !key.is_empty());
    let project_id = id(&project, "project_id");
    let mcp = lease_project_mcp(db, project_id.as_deref(), &[project_mcp_agent(Some("workstream"), &adapter).as_str()], public_key.as_deref()).await?;

    let tool_token = random_uuid();
    let mut open_change_url: Option<String> = None;
    let repo_provider = repo_row.as_ref().map(|repo| provider(context, text(repo, "remote_url").as_deref().filter(|url| !url.is_empty()), id(repo, "provider").as_deref()));
    if let (Some(repo), Some((provider, _))) = (&repo_row, &repo_provider) {
        if id(repo, "remote_url").is_some() && provider != crate::domain::providers::LOCAL_PROVIDER {
            open_change_url = Some(format!("{base}/api/agent/tools/open-change"));
        }
    }
    let image_url = format!("{base}/api/agent/tools/attach-image");
    let memory_url = format!("{base}/api/agent/tools/memory-candidate");
    let approval_url = format!("{base}{TOOL_APPROVAL_PATH}");
    let configuration = project_configuration(db, &ws_id).await?;
    let virtual_desktop = project_virtual_desktop(&configuration);
    let project_repo_list = match &project_id {
        Some(project_id) => project_repos(db, project_id).await?,
        None => Vec::new(),
    };
    // An investigation reports findings in its final message: it records no discovery, opens no change request and switches no repository.
    let investigating = text(&project, "kind").as_deref() == Some("investigation");
    // A release checks and follows the runbook: it reports on the release, and changes nothing in the repository itself.
    let releasing = text(&project, "kind").as_deref() == Some(WorkstreamKind::Release.as_str());
    let engineering = !investigating && !releasing;
    // A project whose workflow sends tickets to a Discovery node has that node judge them; the run does not discover itself.
    crate::plugins::refresh_harness_registry(db).await?;
    let node_judges = crate::domain::workflow_dispatch::entry_reaches(&configuration, "ticket.ready", "discovery");
    let switchable = !conflict_fix && engineering && id(&project, "pr_url").is_none() && repo_switch_offered(&project_repo_list, id(&project, "repo_id").as_deref());
    let plugin_tools = context.plugin_host.lease_tools(project_id.as_deref().unwrap_or_default()).await;
    let resolved_tools = resolve_lease_tool_grants(
        db,
        &LeaseToolInput {
            project_id: project_id.as_deref().unwrap_or_default(),
            role: "engineering",
            api_base_url: Some(base),
            endpoints: vec![
                ("pr.open", open_change_url.clone().filter(|_| !releasing)),
                ("image.add", Some(image_url.clone())),
                ("memory.propose", Some(memory_url.clone())),
                ("discovery.record", (engineering && !node_judges).then(|| format!("{base}/api/agent/tools/discovery"))),
                ("playbook.record", engineering.then(|| format!("{base}/api/agent/tools/playbook"))),
                (crate::domain::releases::REPORT_TOOL, releasing.then(|| format!("{base}/api/agent/tools/release"))),
                ("repo.switch", switchable.then(|| format!("{base}/api/agent/tools/repo-switch"))),
                ("investigate", Some(format!("{base}/api/agent/tools/investigate"))),
                ("workstream.status", Some(format!("{base}/api/agent/tools/status"))),
                ("desktop", virtual_desktop.enabled.then(|| format!("{base}/api/agent/tools/desktop"))),
                (CREDENTIAL_FILE_TOOL, engineering.then(|| format!("{base}/api/agent/tools/credential-file"))),
            ],
            plugin_tools: &plugin_tools,
            instructions: context.plugin_host.agent_instructions("engineering"),
        },
    )
    .await?;
    // A question is answered, not worked: it holds no tool.
    let resolved_tools = if question { ResolvedLeaseTools { grants: Vec::new(), instructions: Vec::new(), ..resolved_tools } } else { resolved_tools };
    let granted: HashSet<String> = resolved_tools.grants.iter().map(|grant| grant.id.clone()).collect();
    let has = |id: &str| granted.contains(id);
    let mut agent_tools = json!({
        "openChangeUrl": if has("pr.open") { json!(open_change_url) } else { Value::Null },
        "imageUrl": if has("image.add") { image_url.clone() } else { String::new() },
        "approvalUrl": approval_url,
        "token": tool_token,
    });
    if has("memory.propose") {
        agent_tools["memoryUrl"] = json!(memory_url);
    }

    // The harness's own session lives in a checkout this run does not have, so a question reads the transcript instead.
    let resume = if question { None } else { resume_session_id(db, &ws_id, &adapter, runtime_id).await? };
    let profile = match id(run, "profile_id") {
        Some(profile_id) => profile_payload(db, &profile_id).await?,
        None => None,
    };
    let profile_settings = profile.as_ref().and_then(|profile| profile.get("settings")).cloned().unwrap_or(Value::Null);
    let profile_id_owned = id(run, "profile_id");
    let billing_input = ResolveBillingInput {
        adapter: &adapter,
        profile_id: profile_id_owned.as_deref(),
        profile_settings: &profile_settings,
        project_configuration: &configuration,
    };
    let resolved_billing = match resolve_billing(db, &billing_input).await? {
        Ok(resolved) => resolved,
        Err(error) => {
            let source = if profile_billing_mode(&profile_settings).is_some() {
                "profile"
            } else if project_billing_mode(&configuration).is_some() {
                "project"
            } else {
                "default"
            };
            sqlx::query("update runs set billing_mode = 'subscription', billing_label = 'Subscription usage', billing_source = $2 where id = $1")
                .bind(&run_id)
                .bind(source)
                .execute(db)
                .await?;
            return Err(fail(error));
        }
    };
    let billing = resolved_billing.billing.clone();

    let task_id = text_or(run, "task_id", "");
    let attachment_ids = run_input_attachment_ids(db, &task_id).await?;
    let payloads = attachment_payloads(db, &context.data_dir, &attachment_ids).await?;
    let attachments: Vec<Value> = payloads
        .iter()
        .map(|attachment| {
            json!({
                "id": attachment["id"],
                "name": attachment["name"],
                "mimeType": attachment["mimeType"],
                "size": attachment["size"].as_f64().or_else(|| attachment["size"].as_str().and_then(|size| size.parse().ok())).map_or(json!(null), |size| json!(size as i64)),
                "data": attachment["data"],
            })
        })
        .collect();
    let metadata = attachment_metadata(db, &attachment_ids).await?;
    let payload_ids: HashSet<&str> = payloads.iter().filter_map(|attachment| attachment["id"].as_str()).collect();
    let attachment_snapshot: Vec<Value> = attachment_ids
        .iter()
        .map(|attachment_id| {
            let meta = metadata.iter().find(|meta| meta["id"].as_str() == Some(attachment_id.as_str()));
            let readable = payload_ids.contains(attachment_id.as_str());
            json!({
                "id": attachment_id,
                "name": meta.and_then(|meta| meta["name"].as_str()).map_or_else(|| format!("attachment {attachment_id}"), str::to_string),
                "mimeType": meta.and_then(|meta| meta["mimeType"].as_str()).unwrap_or("application/octet-stream"),
                "size": meta.map_or(json!(0), |meta| meta["size"].clone()),
                "readable": readable,
                "reason": if readable { Value::Null } else { json!("The stored bytes could not be read when this run started.") },
            })
        })
        .collect();

    let project_task_id = id(run, "ws_project_task_id").filter(|_| !question);
    let ticket = capture_run_task_snapshot(db, &run_id, project_task_id.as_deref(), &attachment_snapshot).await?;
    let mut task_input = Map::new();
    task_input.insert("title".into(), run.get("task_title").cloned().unwrap_or(Value::Null));
    task_input.insert("objective".into(), run.get("task_objective").cloned().unwrap_or(Value::Null));
    task_input.insert("risk".into(), run.get("task_risk").cloned().unwrap_or(Value::Null));
    task_input.insert("attachments".into(), json!(attachments));
    let mut task = match build_worker_kickoff_task(db, project_task_id.as_deref(), worktree_path.as_deref(), task_input, git_lease.is_some()).await? {
        Ok(task) => task,
        Err(missing) => return Err(GrantError::DesignMissing { message: missing.message, code: missing.code }),
    };
    let mut objective = autopilot_contracts::js::to_string(task.get("objective")).unwrap_or_default();
    objective += &ticket_brief_prompt(ticket.as_ref(), &objective);
    if question {
        objective += &question_transcript(db, &ws_id).await?;
    }
    let playbook = project_playbook(&configuration);
    let setup_command = playbook.get("setup").cloned();
    objective += &playbook_prompt(&playbook, &playbook_records(&configuration));
    objective += &run_kickoff_brief(db, &ws_id, &run_id, has("workstream.status")).await?;
    if has("playbook.record") {
        objective += &playbook_record_prompt(&playbook);
    }
    if has("repo.switch") {
        objective += &repo_switch_prompt(&project_repo_list, id(&project, "repo_id").as_deref());
    }
    if has("investigate") {
        objective += &investigate_prompt();
    }
    if has("desktop") {
        objective += &desktop_prompt(virtual_desktop.kind);
    }
    let credential_names = match &project_id {
        Some(project_id) => crate::domain::configuration::stored_credential_names(db, project_id).await?,
        None => Vec::new(),
    };
    objective += &crate::domain::credential_files::credential_file_prompt(has(CREDENTIAL_FILE_TOOL), &credential_names);
    let investigation_kind = if has("investigate") {
        let investigation = prepare_investigation_run(db, project_task_id.as_deref(), &ws_id).await?;
        objective += &investigation.prompt;
        investigation.kind
    } else {
        "none"
    };
    if (has("discovery.record") || (node_judges && !investigating && !question)) && investigation_kind != "investigate" {
        let discovery = prepare_discovery_run(db, project_task_id.as_deref(), &ws_id, &objective, node_judges).await?;
        objective += &discovery.prompt;
        if let Some(attention) = discovery.attention {
            let mut tx = db.begin().await?;
            append_workstream(&mut tx, &ws_id, &[("discovery.recorded", attention)], "system").await?;
            tx.commit().await?;
        }
        if let Some(superseded) = discovery.superseded_workstream_id {
            let dedupe = format!("discovery:{}", project_task_id.as_deref().unwrap_or("null"));
            let mut tx = db.begin().await?;
            append_workstream(&mut tx, &superseded, &[("attention.resolved", json!({ "dedupeKey": dedupe }))], "system").await?;
            tx.commit().await?;
        }
    }
    let memory_blocked = match &project_id {
        Some(project_id) => crate::domain::workstream_permissions::blocked_for_project(db, project_id, WorkstreamKind::from_stored(text(&project, "kind").as_deref()), PermissionArea::Memory, PermissionAccess::Read).await?,
        None => None,
    };
    if let Some(project_id) = project_id.as_ref().filter(|_| memory_blocked.is_none()) {
        let query = autopilot_contracts::js::truncate(
            &format!("{}\n{}", text_or(run, "task_title", "undefined"), text_or(run, "task_objective", "")),
            400,
        );
        let selection = select_for_task(db, project_id, &query, autopilot_contracts::memory::MemoryAudience::Worker).await?;
        let snapshot = get_or_create_injection(
            db,
            &InjectionInput { project_id, subject_kind: "worker_run", subject_id: &run_id, surface: "workstream", query: &query, selection: &selection },
        )
        .await?;
        let note = autopilot_contracts::js::to_string(snapshot.get("note")).unwrap_or_default();
        objective = [objective.as_str(), "", note.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
    }
    if let Some(refusal) = &memory_blocked {
        objective = format!("{objective}\n\nProject memory is withheld from this run. {refusal}");
    }
    task.insert("objective".into(), json!(objective));

    let tool_urls = LeaseToolUrls {
        open_change_url: Some(agent_tools["openChangeUrl"].as_str().map(str::to_string)),
        image_url: Some(agent_tools["imageUrl"].as_str().map(str::to_string)),
        planning_url: None,
        memory_url: Some(agent_tools.get("memoryUrl").and_then(Value::as_str).map(str::to_string)),
    };
    let chat = lease_chat(
        ChatSurface::Workstream,
        &LeaseChatOptions {
            conflict_fix,
            tools: Some(&tool_urls),
            tool_grants: Some(resolved_tools.grants.clone()),
            instructions: Some(resolved_tools.instructions.clone()),
            voice: false,
        },
    );
    let chat = if question { question_chat(chat) } else { chat };
    let mut chat = chat;
    if investigating {
        // No checkout: the run works in a scratch directory, so there is nothing of a repository to change.
        chat.workspace = autopilot_contracts::chat::ChatWorkspace::Scratch;
    }
    let chat = serde_json::to_value(&chat).map_err(|err| fail(err.to_string()))?;

    let epoch: i32 = sqlx::query_scalar("select coalesce(max(epoch),0)::int from leases where run_id = $1").bind(&run_id).fetch_one(db).await?;
    let epoch = epoch + 1;
    let lease_id = new_id("lease");
    let stored_git = git_lease.as_ref().filter(|git| git.get("mode").and_then(Value::as_str) != Some("forge"));
    sqlx::query(&format!(
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token, runtime_incarnation, git)
         values ($1,$2,$3,$4, now() + interval '{LEASE_TTL}', $5, $6, $7::jsonb)"
    ))
    .bind(&lease_id)
    .bind(&run_id)
    .bind(runtime_id)
    .bind(epoch)
    .bind(agent_tools["token"].as_str())
    .bind(options.incarnation)
    .bind(stored_git.cloned())
    .execute(db)
    .await?;
    let broker = issue_broker_capability(db, &lease_id, &billing, &resolved_billing.account).await?;
    pin_lease_tools(db, &lease_id, &resolved_tools).await?;
    let repository_mode = if mode == "forge" { "forge" } else if options.git { "git" } else { "shared" };
    let recorded_base_sha = run_base_sha.clone().or_else(|| if mode == "forge" { None } else { base_sha.clone() });
    let forge_credential = git_lease
        .as_ref()
        .and_then(|git| git.get("forge"))
        .and_then(|forge| forge.get("access"))
        .filter(|access| !access.is_null())
        .or_else(|| shared_forge.as_ref().and_then(|forge| forge.get("access")).filter(|access| !access.is_null()))
        .is_some();
    let repo_value = repo_row.clone().map_or(Value::Null, Value::Object);
    let task_value = Value::Object(task.clone());
    let attachments_value = json!(attachment_snapshot);
    let design = task.get("design").cloned().unwrap_or(Value::Null);
    let broker_value = broker.clone().unwrap_or(Value::Null);
    let model = text(run, "model");
    let profile_id = id(run, "profile_id");
    capture_run_context_snapshot(
        db,
        &RunContextInput {
            run_id: &run_id,
            project_id: project_id.as_deref().unwrap_or_default(),
            configuration: &configuration,
            task: &task_value,
            prompt_parts: &chat["promptParts"],
            tools: &resolved_tools,
            attachments: &attachments_value,
            design: &design,
            adapter: &adapter,
            model: model.as_deref(),
            profile_id: profile_id.as_deref(),
            runtime_id: Some(runtime_id),
            resume_session: resume.is_some(),
            conflict_fix,
            billing: &billing,
            credential: &credential,
            broker: &broker_value,
            repository: RunContextRepository {
                repo: &repo_value,
                provider_id: repo_provider.as_ref().map(|(id, _)| id.as_str()),
                provider_label: repo_provider.as_ref().map(|(_, label)| label.as_str()),
                branch: &branch,
                base_branch: &base_branch,
                base_sha: recorded_base_sha.as_deref(),
                mode: repository_mode,
                push: repo_row.is_some() && git_lease.is_some(),
                open_change_request: has("pr.open"),
                forge_credential,
            },
        },
    )
    .await?;
    sqlx::query(
        "update runs set runtime_id = $2, branch = $3, worktree_path = $4, base_sha = $5,
                billing_mode = $6, billing_label = $7, billing_source = $8, broker_account_id = $9,
                started_at = coalesce(started_at, now()), finished_at = null, waiting = null, error = null
          where id = $1",
    )
    .bind(&run_id)
    .bind(runtime_id)
    .bind(&branch)
    .bind(&worktree_path)
    .bind(&recorded_base_sha)
    .bind(billing["mode"].as_str())
    .bind(billing["label"].as_str())
    .bind(billing["source"].as_str())
    .bind(billing["accountId"].as_str())
    .execute(db)
    .await?;

    let checkpoint_base = run_base_sha.clone().or_else(|| base_sha.clone());
    let mut conn = db.acquire().await?;
    let saved = save_run_checkpoint(
        &mut conn,
        &CheckpointIdentity {
            run_id: &run_id,
            workstream_id: &ws_id,
            branch: Some(&branch),
            worktree_path: worktree_path.as_deref(),
            base_sha: checkpoint_base.as_deref(),
            head_sha: head_sha.as_deref(),
            resume_session_id: resume.as_deref(),
        },
    )
    .await?;
    let mut events = vec![(
        "run.leased",
        json!({ "runId": run_id, "runtimeId": runtime_id, "epoch": epoch, "branch": branch, "worktree": worktree_path.clone().unwrap_or_default() }),
    )];
    if recovered {
        if let Some(checkpoint) = record_run_recovery(&mut conn, &run_id).await? {
            events.push((
                "run.resumed",
                json!({
                    "runId": checkpoint.run_id,
                    "reason": format!("Resumed after an interruption; continuing from {}.", safe_point_of(Some(&saved), false)),
                    "runtimeId": runtime_id,
                    "epoch": epoch,
                    "recovery": checkpoint.recoveries,
                    "maxRecoveries": MAX_RUN_RECOVERIES,
                    "branch": checkpoint.branch.clone().unwrap_or_default(),
                    "worktree": checkpoint.worktree_path.clone().unwrap_or_default(),
                    "safePoint": safe_point_of(Some(&checkpoint), false),
                }),
            ));
        }
    }
    drop(conn);
    if let Some(approval_id) = &commit_limit_override {
        events.push(("run.progress", json!({ "runId": run_id, "message": crate::domain::commit_limit::claimed_note(approval_id) })));
    }
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, &ws_id, &events, "system").await?;
    tx.commit().await?;

    let mut lease = json!({
        "type": "lease",
        "leaseId": lease_id,
        "epoch": epoch,
        "runId": run_id,
        "workstreamId": ws_id,
        "projectId": id(&project, "project_id"),
        "adapter": adapter,
        "model": text_or(run, "model", ""),
        "task": task_value,
        "tools": agent_tools,
        "resumeSessionId": resume,
        "chat": chat,
        "conflictFix": conflict_fix,
        "profile": profile.as_ref().map_or(Value::Null, |profile| json!({
            "configDirEnv": profile["configDirEnv"],
            "subdir": profile["subdir"],
            "files": profile["files"],
            "settings": if profile["settings"].is_null() { json!({}) } else { profile["settings"].clone() },
            "sourcePath": profile["sourcePath"],
        })),
        "credential": if billing["mode"] == "subscription" { Value::Null } else { credential.clone() },
        "billing": billing,
    });
    if let Some(setup) = setup_command {
        lease["setup"] = json!(setup);
    }
    if let Some(approval_id) = commit_limit_override {
        lease["commitLimitOverride"] = json!(approval_id);
    }
    if let Some(broker) = broker {
        lease["broker"] = broker;
    }
    if let Some(git) = &git_lease {
        lease["git"] = git.clone();
    }
    if !project_files.is_empty() {
        lease["projectFiles"] = json!(project_files);
    }
    if let Some(mcp) = mcp {
        lease["mcp"] = mcp;
    }
    let scratch = (investigating && !options.git).then(|| home_path(&context.data_dir, &ws_id).display().to_string());
    let mut workspace = json!({ "path": worktree_path.clone().or(scratch).unwrap_or_default() });
    if releasing {
        // The checkout is for running the checks; nothing the release run leaves is committed or pushed.
        lease["readOnly"] = json!(true);
    }
    if question {
        // A computer without the git transport needs a directory from here; one with it makes its own scratch directory.
        workspace["path"] = json!(context.data_dir.join("scratch").join("question").join(&ws_id).display().to_string());
        lease["readOnly"] = json!(true);
    }
    if options.git {
        workspace["transport"] = json!("git");
    }
    if let Some(forge) = shared_forge {
        workspace["forge"] = forge;
    }
    workspace["branch"] = json!(branch);
    workspace["baseRef"] = json!(text_or(run, "ws_branch", ""));
    workspace["baseBranch"] = json!(base_branch);
    workspace["repoPath"] = json!(match (&worktree_path, id(&project, "repo_id")) {
        (Some(_), Some(repo_id)) => mirror_path(&context.data_dir, &repo_id).display().to_string(),
        _ => String::new(),
    });
    lease["workspace"] = workspace;
    Ok(lease)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_runs_in_scratch_with_no_tools_rules_or_resumed_session() {
        let chat = lease_chat(ChatSurface::Workstream, &LeaseChatOptions::default());
        assert_eq!(chat.workspace, ChatWorkspace::GitWorktree);
        let question = question_chat(chat);
        assert_eq!(question.workspace, ChatWorkspace::Scratch);
        assert_eq!(question.session, Some(ChatSession::None));
        assert!(question.prompt_parts.is_empty() && question.tool_grants.is_empty());
    }
}
