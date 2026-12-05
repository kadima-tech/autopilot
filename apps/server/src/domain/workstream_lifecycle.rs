//! What happens to a workstream around its runs when this server owns the
//! run lifecycle (`AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`):
//! opening and updating its change request, archiving it, and the commits a
//! computer holds unpushed. Port of `openChange`, `openChangeFor`,
//! `autoOpenChange`, `publishChangeEvent`, `recordChangeFailure`,
//! `requestedChange`, `setArchived`, `releaseCheckouts`, `closeArchivedChange`,
//! `recordUnpushedWork`, `retryUnpushed` and `discardUnpushed` in
//! `apps/api/src/domain/commands.ts`, and `closeSupersededChangeRequest`
//! (`change-sync.ts`). Forge code runs on the plugin host.
//!
//! The TypeScript copies stay for the TypeScript hub's completion path and its
//! in-process callers (planning, the chat engine, the MCP endpoint).

use autopilot_contracts::change_request::{change_request_number, readiness_of, ChangeRequestReadiness};
use autopilot_contracts::follow_ups::clean_follow_ups;
use autopilot_contracts::js;
use autopilot_contracts::stream::{release_workspaces, StreamHintKind};
use autopilot_contracts::workflow_events::builtin_node_containers;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::change_request::{advance_project_task_for_delivery, resolve_change_request, with_design_reference, with_ticket, RequestedChange};
use crate::domain::change_sync::{linked_change_request, same_change_request};
use crate::domain::commands::cancel_run;
use crate::domain::forge_workspace::{unpushed_work_of, UnpushedWork};
use crate::domain::hosted_commands::Reach;
use crate::domain::providers::parse_repo_slug;
use crate::domain::repo_manager::{check_merge, commits_ahead, release_workstream, DiffStat, Mirrors, GIT_NETWORK_TIMEOUT_MS};
use crate::domain::store::append_workstream;
use crate::domain::views::parse_stored_change;
use crate::domain::workflow_dispatch::{deliver_workflow_event, WorkflowEvent};
use crate::plugin_host::{PluginHost, Provider};
use crate::stream;

pub type Row = Map<String, Value>;

/// The command types that run here when this server owns the run lifecycle.
pub const COMMANDS: &[&str] = &[
    "workstream.archive",
    "workstream.openChange",
    "workstream.unpushed.discard",
    "workstream.unpushed.retry",
    "workstream.markReady",
    "workstream.fixConflicts",
    "approval.resolve",
    "workstream.integrate",
];

/// A row as its columns in JSON, the way the TypeScript side reads it.
pub async fn row(db: &PgPool, table: &str, id: &str) -> sqlx::Result<Option<Row>> {
    let value: Option<Value> = sqlx::query_scalar(&format!("select to_jsonb(t) from {table} t where id = $1")).bind(id).fetch_optional(db).await?;
    Ok(value.and_then(|value| value.as_object().cloned()))
}

pub fn text(row: &Row, key: &str) -> String {
    js::to_string(row.get(key).filter(|value| !value.is_null())).unwrap_or_default()
}

fn present<'a>(row: &'a Row, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

/// Append events to a workstream in a transaction of their own (`store.append`).
pub async fn append(db: &PgPool, workstream_id: &str, events: &[(&str, Value)], actor_id: &str) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, workstream_id, events, actor_id).await?;
    Ok(tx.commit().await?)
}

async fn board_changed(db: &PgPool) -> anyhow::Result<()> {
    let mut conn = db.acquire().await?;
    Ok(stream::publish_hint(&mut conn, StreamHintKind::Board).await?)
}

/// `requestedChange`: the latest copy the agent supplied through `autopilot pr open`, and its follow-ups.
pub async fn requested_change(db: &PgPool, run_id: &str) -> sqlx::Result<Option<(RequestedChange, Vec<String>)>> {
    let payload: Option<Value> =
        sqlx::query_scalar("select payload from events where run_id = $1 and type = 'change.requested' order by seq desc limit 1").bind(run_id).fetch_optional(db).await?;
    let Some(payload) = payload.map(|payload| stored_json(&payload)) else { return Ok(None) };
    let string = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_string);
    let follow_ups: Vec<String> = payload.get("followUps").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    Ok(Some((RequestedChange { title: string("title"), body: string("body"), draft: Some(js::truthy(payload.get("draft"))) }, clean_follow_ups(&follow_ups))))
}

async fn runtime_name(db: &PgPool, runtime_id: &str) -> sqlx::Result<String> {
    let name: Option<Option<String>> = sqlx::query_scalar("select name from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    Ok(name.flatten().unwrap_or_else(|| runtime_id.to_string()))
}

pub fn unpushed_of(ws: &Row) -> Option<UnpushedWork> {
    unpushed_work_of(present(ws, "unpushed_runtime_id"), present(ws, "unpushed_sha"), present(ws, "unpushed_refused"))
}

/// `recordUnpushedWork`: say who holds the workstream's unpushed commits when that changed.
pub async fn record_unpushed_work(db: &PgPool, ws: &Row, next: Option<UnpushedWork>, actor_id: &str) -> anyhow::Result<()> {
    let current = unpushed_of(ws);
    if current == next {
        return Ok(());
    }
    let event = match (&next, &current) {
        (Some(next), _) => {
            let mut payload = json!({ "runtimeId": next.runtime_id, "runtimeName": runtime_name(db, &next.runtime_id).await?, "sha": next.sha });
            if let Some(kind) = &next.refused {
                payload["refused"] = json!({ "kind": kind });
            }
            ("workstream.unpushed.held", payload)
        }
        (None, Some(current)) => (
            "workstream.unpushed.cleared",
            json!({ "reason": "pushed", "runtimeName": runtime_name(db, &current.runtime_id).await?, "sha": current.sha }),
        ),
        (None, None) => return Ok(()),
    };
    append(db, &text(ws, "id"), &[event], actor_id).await
}

fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// `workstream.unpushed.retry`: lift the refusal and push again, retrying the failed run when nothing waits.
pub async fn retry_unpushed(reach: &Reach<'_>, workstream_id: &str, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let Some(held) = unpushed_of(&ws).filter(|held| held.refused.is_some()) else {
        return Ok(Err("No push of this workstream is waiting to be retried".into()));
    };
    record_unpushed_work(db, &ws, Some(UnpushedWork { refused: None, ..held.clone() }), actor_id).await?;
    let waiting: Option<String> = sqlx::query_scalar("select id from runs where workstream_id = $1 and status = 'queued' limit 1").bind(workstream_id).fetch_optional(db).await?;
    let mut started = false;
    if waiting.is_some() {
        sqlx::query("update runs set waiting = null where workstream_id = $1 and status = 'queued'").bind(workstream_id).execute(db).await?;
        if let Some(hub) = reach.hub {
            hub.wake();
        }
    } else {
        let last: Option<(String, Option<String>)> =
            sqlx::query_as("select id, status from runs where workstream_id = $1 order by created_at desc limit 1").bind(workstream_id).fetch_optional(db).await?;
        if let Some((last_id, _)) = last.filter(|(_, status)| matches!(status.as_deref(), Some("failed" | "cancelled"))) {
            if let Err(error) = crate::domain::tasks::retry_task(db, &last_id, actor_id).await? {
                return Ok(Err(error));
            }
            started = true;
        }
    }
    let name = runtime_name(db, &held.runtime_id).await?;
    let next = if started || waiting.is_some() { "A run on it starts now and pushes them when it ends." } else { "The next run on it pushes them when it ends." };
    let message = format!("Autopilot pushes the commits on {name} ({}) again. {next}", short(&held.sha));
    Ok(Ok(json!({ "workstreamId": workstream_id, "runtimeName": name, "sha": held.sha, "message": message })))
}

/// `workstream.unpushed.discard`: stop waiting for the computer that holds unpushed commits.
pub async fn discard_unpushed(reach: &Reach<'_>, workstream_id: &str, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let Some(held) = unpushed_of(&ws) else { return Ok(Err("No computer holds unpushed commits of this workstream".into())) };
    let name = runtime_name(db, &held.runtime_id).await?;
    sqlx::query("update runs set waiting = null where workstream_id = $1 and status = 'queued'").bind(workstream_id).execute(db).await?;
    append(db, workstream_id, &[("workstream.unpushed.cleared", json!({ "reason": "discarded", "runtimeName": name, "sha": held.sha }))], actor_id).await?;
    if let Some(hub) = reach.hub {
        hub.wake();
    }
    let message = format!(
        "Autopilot no longer waits for {name}. Its unpushed commits ({}) will not be pushed; the next run starts from what the forge has, on any computer. They are not deleted from {name}'s checkout.",
        short(&held.sha)
    );
    Ok(Ok(json!({ "workstreamId": workstream_id, "runtimeName": name, "sha": held.sha, "message": message })))
}

/// A provider's `detect`, as `{ available, detail, capabilities }`; the local mirror answers for itself.
pub(crate) async fn detect(host: &PluginHost, provider: &Provider) -> Result<Value, String> {
    match provider {
        Provider::Local => Ok(json!({ "available": true, "detail": "integrates by fast-forward; no remote or review step", "capabilities": { "push": false, "changeRequests": false } })),
        Provider::Forge(forge) => host.forge_call(&forge.id, "detect", json!([])).await.map_err(|error| error.message),
    }
}

fn mirrors<'a>(reach: &'a Reach<'a>) -> Mirrors<'a> {
    Mirrors { db: reach.db, data_dir: reach.data_dir, hub: reach.hub, network_timeout_ms: GIT_NETWORK_TIMEOUT_MS }
}

enum Ahead {
    Count(Option<u64>),
    Conflict,
}

/// `commitsAheadOfFetchedBase`: how far the mirror's branch is ahead of the fetched base, or a conflict.
async fn commits_ahead_of_fetched_base(reach: &Reach<'_>, repo_id: &str, remote_url: &str, base_branch: &str, branch: &str) -> Result<Ahead, String> {
    let mirror = crate::domain::repo_manager::mirror_path(reach.data_dir, repo_id);
    let (_, base_ref) = mirrors(reach).fetch_base(&mirror, remote_url, base_branch).await.map_err(|err| err.message())?;
    let ahead = commits_ahead(&mirror, &base_ref, branch).await;
    if ahead == Some(0) {
        return Ok(Ahead::Count(Some(0)));
    }
    Ok(if check_merge(&mirror, &base_ref, branch).await.conflict == Some(true) { Ahead::Conflict } else { Ahead::Count(ahead) })
}

/// The provider a workstream's change request goes through.
pub(crate) fn provider_of(host: &PluginHost, ws: &Row, repo: &Row, explicit: Option<&str>) -> Provider {
    let explicit = explicit.or_else(|| present(ws, "pr_provider")).or_else(|| present(repo, "provider"));
    host.provider_for_remote(present(repo, "remote_url"), explicit)
}

/// `workstream.openChange`'s payload, less the workstream.
#[derive(Default)]
pub struct OpenChange {
    pub title: Option<String>,
    pub body: Option<String>,
    pub draft: Option<bool>,
    pub provider: Option<String>,
}

/// `openChange`: open a reviewable change for a workstream whose latest run completed.
pub async fn open_change(reach: &Reach<'_>, workstream_id: &str, payload: OpenChange, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    if let Some(url) = ws.get("pr_url").filter(|url| js::truthy(Some(url))) {
        return Ok(Err(format!("A change request is already open: {}", js::to_string(Some(url)).unwrap_or_default())));
    }
    let Some(repo_id) = present(&ws, "repo_id") else { return Ok(Err("No repository linked to this workstream".into())) };
    let Some(repo) = row(db, "repos", repo_id).await? else { return Ok(Err("Unknown repository".into())) };
    if present(&repo, "remote_url").is_none() {
        return Ok(Err("This repository has no remote — add one to open a change request".into()));
    }
    let latest: Option<Value> =
        sqlx::query_scalar("select to_jsonb(r) from runs r where workstream_id = $1 order by created_at desc limit 1").bind(workstream_id).fetch_optional(db).await?;
    let Some(latest) = latest.and_then(|run| run.as_object().cloned()).filter(|run| text(run, "status") == "completed") else {
        return Ok(Err("The latest run has not completed; there is nothing to review yet".into()));
    };
    let requested = requested_change(db, &text(&latest, "id")).await?.map(|(requested, _)| requested).unwrap_or_default();
    let change = RequestedChange { title: payload.title.or(requested.title), body: payload.body.or(requested.body), draft: payload.draft.or(requested.draft) };
    open_change_for(reach, &ws, &latest, change, payload.provider.as_deref(), actor_id).await
}

/// `openChangeFor`: check the branch, push it and open the change request, then tell the board and the workflow.
pub async fn open_change_for(
    reach: &Reach<'_>,
    ws: &Row,
    run: &Row,
    requested: RequestedChange,
    explicit_provider: Option<&str>,
    actor_id: &str,
) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(repo_id) = present(ws, "repo_id") else { return Ok(Err("No repository linked to this workstream".into())) };
    let Some(repo) = row(db, "repos", repo_id).await? else { return Ok(Err("Unknown repository".into())) };
    let Some(remote_url) = present(&repo, "remote_url").map(str::to_string) else {
        return Ok(Err("This repository has no remote — add one to open a change request".into()));
    };
    let provider = provider_of(reach.host, ws, &repo, explicit_provider);
    let label = provider.label().to_string();
    let status = match detect(reach.host, &provider).await {
        Ok(status) => status,
        Err(error) => return Err(anyhow::anyhow!(error)),
    };
    if !js::truthy(status.get("available")) {
        return Ok(Err(format!("{label} is unavailable: {}", js::to_string(status.get("detail")).unwrap_or_else(|| "undefined".into()))));
    }
    if !js::truthy(status.pointer("/capabilities/changeRequests")) {
        return Ok(Err(format!("{label} does not support change requests")));
    }
    let Provider::Forge(forge) = &provider else { return Ok(Err(format!("{label} does not support change requests"))) };
    let base_branch = present(ws, "base_branch").unwrap_or("main").to_string();
    let branch = text(ws, "branch");
    let forge_mode = present(ws, "workspace_mode") == Some("forge");
    let ahead = if forge_mode {
        match reach.host.forge_call(&forge.id, "compare", json!([remote_url, base_branch, branch])).await {
            Ok(compared) => Ok(Ahead::Count(compared.get("aheadBy").and_then(Value::as_u64))),
            Err(error) if error.name.as_deref() == Some("ForgeRefNotFoundError") => {
                let holder = match unpushed_of(ws) {
                    Some(held) => Some(runtime_name(db, &held.runtime_id).await?),
                    None => None,
                };
                let place = holder.map(|holder| format!(" (its commits are on {holder})")).unwrap_or_default();
                return Ok(Err(format!("This workstream's branch is not on {label} yet: its last run did not push{place}. Send a message or retry to push it.")));
            }
            Err(error) => Err(error.message),
        }
    } else {
        commits_ahead_of_fetched_base(reach, repo_id, &remote_url, &base_branch, &branch).await
    };
    match ahead {
        Ok(Ahead::Count(Some(0))) => {
            return Ok(Err(format!("{branch} has no commits beyond the latest {base_branch}, so there is nothing to review. Archive the workstream instead.")));
        }
        Ok(Ahead::Conflict) => {
            return Ok(Err(format!("The branch conflicts with the latest {base_branch}. Resolve the conflict and rerun before opening a pull request.")));
        }
        Ok(Ahead::Count(_)) => {}
        Err(detail) => return Ok(Err(format!("Could not verify {branch} against the latest {base_branch}: {detail}"))),
    }
    let mirror = crate::domain::repo_manager::mirror_path(reach.data_dir, repo_id);
    if !forge_mode {
        if let Err(error) = reach.host.forge_call(&forge.id, "push", json!([mirror.to_string_lossy(), branch, remote_url])).await {
            return Ok(Err(error.message));
        }
    }
    let summary = text(run, "summary");
    let draft = with_design_reference(resolve_change_request(ws, &summary, &requested), run);
    let slug = parse_repo_slug(Some(&remote_url));
    let draft = with_ticket(db, reach.host, draft, ws, slug.as_deref()).await?;
    let repo_ref = json!({ "slug": slug.clone().map_or_else(|| repo.get("name").cloned().unwrap_or(Value::Null), Value::String), "remoteUrl": remote_url });
    let request = json!({ "repo": repo_ref, "head": branch, "base": ws.get("base_branch"), "title": draft.title, "body": draft.body, "draft": draft.draft });
    let change = match reach.host.forge_call(&forge.id, "createChangeRequest", json!([request])).await {
        Ok(change) => change,
        Err(error) => return Ok(Err(error.message)),
    };
    let workstream_id = text(ws, "id");
    let opened = json!({ "provider": change["provider"], "number": change["number"], "url": change["url"], "head": branch, "base": ws.get("base_branch") });
    append(db, &workstream_id, &[("change.opened", opened)], actor_id).await?;
    if advance_project_task_for_delivery(db, present(ws, "project_task_id"), "in_review").await? {
        board_changed(db).await?;
    }
    let base = present(ws, "base_branch").map(str::to_string);
    publish_change_event(reach, "pr.opened", run, ws, &repo, change.get("number").and_then(Value::as_i64), &js::to_string(change.get("url")).unwrap_or_default(), base.as_deref(), Some(&draft.title)).await?;
    Ok(Ok(json!({ "provider": change["provider"], "number": change["number"], "url": change["url"], "branch": branch })))
}

/// The paths a change request or branch changed, read from the forge; empty when unreadable.
async fn changed_paths(host: &PluginHost, provider: &Provider, remote_url: &str, number: Option<i64>, base: &str, branch: &str) -> Vec<String> {
    let Provider::Forge(forge) = provider else { return Vec::new() };
    let compared = match number {
        Some(number) => match host.forge_call(&forge.id, "changeRequestDiff", json!([remote_url, number])).await {
            Err(error) if error.message == "It has no changeRequestDiff" => host.forge_call(&forge.id, "compare", json!([remote_url, base, branch])).await,
            other => other,
        },
        None => host.forge_call(&forge.id, "compare", json!([remote_url, base, branch])).await,
    };
    compared
        .ok()
        .and_then(|compared| compared.get("files").and_then(Value::as_array).cloned())
        .into_iter()
        .flatten()
        .map(|file| js::to_string(file.get("path")).unwrap_or_else(|| "undefined".into()))
        .collect()
}

/// `publishChangeEvent`: tell the project's workflow a change request was opened or updated.
#[allow(clippy::too_many_arguments)]
async fn publish_change_event(
    reach: &Reach<'_>,
    kind: &str,
    run: &Row,
    ws: &Row,
    repo: &Row,
    number: Option<i64>,
    url: &str,
    base: Option<&str>,
    title: Option<&str>,
) -> anyhow::Result<()> {
    let remote_url = text(repo, "remote_url");
    let branch = text(ws, "branch");
    let project_id = text(ws, "project_id");
    let delivered = async {
        let provider = provider_of(reach.host, ws, repo, None);
        let paths = changed_paths(reach.host, &provider, &remote_url, number, base.unwrap_or("main"), &branch).await;
        let source_node_id = engineering_node_id(reach.db, &project_id).await?;
        let mut payload = Map::new();
        payload.insert("id".into(), json!(text(ws, "id")));
        payload.insert("workstreamId".into(), json!(text(ws, "id")));
        if let Some(task) = present(ws, "project_task_id") {
            payload.insert("taskId".into(), json!(task));
        }
        payload.insert("title".into(), json!(title.map_or_else(|| text(ws, "title"), str::to_string)));
        payload.insert("number".into(), json!(number));
        payload.insert("url".into(), json!(url));
        payload.insert("head".into(), ws.get("branch").cloned().unwrap_or(Value::Null));
        payload.insert("base".into(), json!(base.unwrap_or("main")));
        payload.insert("remoteUrl".into(), repo.get("remote_url").cloned().unwrap_or(Value::Null));
        payload.insert("paths".into(), json!(paths));
        let event = WorkflowEvent { project_id: project_id.clone(), kind: kind.to_string(), source_node_id, payload: Value::Object(payload) };
        deliver_workflow_event(reach, None, &event).await.map(drop)
    }
    .await;
    if let Err(error) = delivered {
        let failed = json!({ "runId": run.get("id"), "error": format!("{kind} could not be delivered to the workflow: {error:#}"), "automatic": true });
        append(reach.db, &text(ws, "id"), &[("change.failed", failed)], "worker").await?;
    }
    Ok(())
}

/// `workflowNodeIdForAgent(db, projectId, ENGINEERING_AGENT)`: the project's Engineering node, where its change events come from.
pub(crate) async fn engineering_node_id(db: &PgPool, project_id: &str) -> sqlx::Result<Option<String>> {
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?.flatten();
    let engineering = builtin_node_containers().iter().find(|container| container.capability == "engineering").map(|container| container.id.to_string());
    Ok(engineering.and_then(|agent| {
        autopilot_contracts::project_workflow::project_workflow(&configuration.unwrap_or(Value::Null))
            .workflow
            .nodes
            .into_iter()
            .find(|node| node.agent.as_deref() == Some(agent.as_str()))
            .map(|node| node.id)
    }))
}

/// `recordChangeFailure`: the change request could not be opened or updated; the run's outcome stands.
pub async fn record_change_failure(db: &PgPool, run_id: &str, workstream_id: &str, error: &str, automatic: bool) -> anyhow::Result<()> {
    append(db, workstream_id, &[("change.failed", json!({ "runId": run_id, "error": error, "automatic": automatic }))], "worker").await
}

/// `autoOpenChange`: open the pull request when a run finishes, or push to the open one.
pub async fn auto_open_change(reach: &Reach<'_>, run: &Row, ws: &Row, diffstat: Option<DiffStat>) -> anyhow::Result<()> {
    let db = reach.db;
    let Some(repo_id) = present(ws, "repo_id") else { return Ok(()) };
    let Some(repo) = row(db, "repos", repo_id).await? else { return Ok(()) };
    let Some(remote_url) = present(&repo, "remote_url").map(str::to_string) else { return Ok(()) };
    let run_id = text(run, "id");
    let workstream_id = text(ws, "id");
    let requested = requested_change(db, &run_id).await?.map(|(requested, _)| requested);
    let pr_url = ws.get("pr_url").filter(|url| js::truthy(Some(url))).and_then(|url| js::to_string(Some(url)));
    if diffstat.is_none_or(|stat| stat.files == 0) && pr_url.is_none() {
        return Ok(());
    }
    let provider = provider_of(reach.host, ws, &repo, None);
    let Provider::Forge(forge) = &provider else { return Ok(()) };
    let status = detect(reach.host, &provider)
        .await
        .unwrap_or_else(|detail| json!({ "available": false, "capabilities": { "changeRequests": false }, "detail": detail }));
    if !js::truthy(status.get("available")) || !js::truthy(status.pointer("/capabilities/changeRequests")) {
        let detail = js::to_string(status.get("detail")).unwrap_or_else(|| "undefined".into());
        record_change_failure(db, &run_id, &workstream_id, &format!("{} cannot open the pull request: {detail}", forge.label), true).await?;
        return Ok(());
    }
    let branch = text(ws, "branch");
    if let Some(pr_url) = pr_url {
        if present(ws, "workspace_mode") != Some("forge") {
            let mirror = crate::domain::repo_manager::mirror_path(reach.data_dir, repo_id);
            if let Err(error) = reach.host.forge_call(&forge.id, "push", json!([mirror.to_string_lossy(), branch, remote_url, branch])).await {
                record_change_failure(db, &run_id, &workstream_id, &format!("Could not update {pr_url}: {}", error.message), false).await?;
                return Ok(());
            }
        }
        let number = change_request_number(ws.get("pr_number").and_then(Value::as_f64), Some(&pr_url));
        let base = present(ws, "base_branch").map(str::to_string);
        return publish_change_event(reach, "pr.updated", run, ws, &repo, number, &pr_url, base.as_deref(), None).await;
    }
    let automatic = requested.is_none();
    match open_change_for(reach, ws, run, requested.unwrap_or_default(), None, "worker").await? {
        Ok(_) => Ok(()),
        Err(error) => Ok(record_change_failure(db, &run_id, &workstream_id, &error, automatic).await?),
    }
}

fn settled(change: &Map<String, Value>) -> bool {
    js::truthy(change.get("merged")) || matches!(change.get("state").and_then(Value::as_str), Some("closed" | "merged" | "locked"))
}

/// `closeSupersededChangeRequest`: close the open change request of a workstream that will not go ahead.
async fn close_superseded_change_request(reach: &Reach<'_>, ws: &Row, comment: &str, actor_id: &str) -> anyhow::Result<Option<Value>> {
    let stored = parse_stored_change(ws.get("pr_status").cloned());
    if stored.as_ref().is_some_and(settled) {
        return Ok(None);
    }
    let linked = match linked_change_request(reach.db, reach.host, ws).await? {
        Ok(linked) => linked,
        Err(error) if error.code == 404 => return Ok(None),
        Err(error) => anyhow::bail!(error.error),
    };
    let live = reach.host.forge_call(&linked.provider, "getChangeRequest", json!([linked.repo, linked.number])).await.map_err(|error| anyhow::anyhow!(error.message))?;
    let workstream_id = text(ws, "id");
    if live.as_object().is_some_and(settled) {
        if !same_change_request(stored.as_ref(), live.as_object()) {
            append(reach.db, &workstream_id, &[("change.observed", json!({ "status": live }))], actor_id).await?;
        }
        return Ok(None);
    }
    let closed = match reach.host.forge_call(&linked.provider, "closeChangeRequest", json!([{ "repo": linked.repo, "number": linked.number, "comment": comment }])).await {
        Ok(closed) => closed,
        Err(error) if error.message == "It has no closeChangeRequest" => return Ok(None),
        Err(error) => anyhow::bail!(error.message),
    };
    append(reach.db, &workstream_id, &[("change.observed", json!({ "status": closed }))], actor_id).await?;
    Ok(Some(closed))
}

/// `releaseCheckouts`: remove a finished workstream's checkouts here and on the workers, unless a run is still in flight.
pub(crate) async fn release_checkouts(reach: &Reach<'_>, ws: &Row) -> anyhow::Result<()> {
    let workstream_id = text(ws, "id");
    let active: Option<i32> = sqlx::query_scalar("select 1 from runs where workstream_id = $1 and status in ('leased','running','recovering') limit 1")
        .bind(&workstream_id)
        .fetch_optional(reach.db)
        .await?;
    if active.is_some() {
        return Ok(());
    }
    let mirror: Option<Option<String>> = match present(ws, "repo_id") {
        Some(repo_id) => sqlx::query_scalar("select mirror_path from repos where id = $1").bind(repo_id).fetch_optional(reach.db).await?,
        None => None,
    };
    if let Some(mirror) = mirror.flatten().filter(|path| !path.is_empty()) {
        if present(ws, "workspace_mode") != Some("forge") {
            if let Err(error) = release_workstream(reach.db, reach.data_dir, std::path::Path::new(&mirror), &workstream_id).await {
                eprintln!("[server] could not remove the checkout of finished workstream {workstream_id}: {error}");
            }
        }
    }
    if let Some(hub) = reach.hub.filter(|hub| hub.run_context().is_some()) {
        hub.release_desktops(std::slice::from_ref(&workstream_id));
    }
    let mut conn = reach.db.acquire().await?;
    stream::publish(&mut conn, &release_workspaces(std::slice::from_ref(&workstream_id))).await?;
    Ok(())
}

/// `setArchived(id, true)`: stop its runs, release its checkouts, record it, and close its change request.
pub async fn archive(reach: &Reach<'_>, workstream_id: &str, actor_id: &str, reason: &str, close_comment: Option<&str>) -> anyhow::Result<Result<Value, String>> {
    archive_closing(reach, workstream_id, actor_id, reason, Some(close_comment)).await
}

/// [`archive`] that leaves its change request open, for a workstream another one continues.
pub async fn archive_keeping_change(reach: &Reach<'_>, workstream_id: &str, actor_id: &str, reason: &str) -> anyhow::Result<Result<Value, String>> {
    archive_closing(reach, workstream_id, actor_id, reason, None).await
}

/// `close`: the change request is closed with this comment (or the default one); `None` keeps it open.
async fn archive_closing(reach: &Reach<'_>, workstream_id: &str, actor_id: &str, reason: &str, close: Option<Option<&str>>) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let unfinished: Vec<String> = sqlx::query_scalar("select id from runs where workstream_id = $1 and status not in ('completed','failed','cancelled') order by created_at")
        .bind(workstream_id)
        .fetch_all(db)
        .await?;
    for run_id in unfinished {
        cancel_run(db, &run_id, actor_id, &format!("the workstream was {reason}")).await?;
    }
    release_checkouts(reach, &ws).await?;
    append(db, workstream_id, &[("workstream.archived", json!({ "reason": reason }))], actor_id).await?;
    let closed = match close {
        Some(close_comment) => {
            let title = present(&ws, "title").unwrap_or(workstream_id).to_string();
            let comment = close_comment.map_or_else(|| crate::domain::change_request::archived_change_comment(&title), str::to_string);
            match close_superseded_change_request(reach, &ws, &comment, actor_id).await {
                Ok(closed) => closed,
                Err(error) => {
                    eprintln!("[server] could not close the change request of archived workstream {workstream_id}: {error:#}");
                    None
                }
            }
        }
        None => None,
    };
    let mut result = json!({ "workstreamId": workstream_id, "archived": true, "branch": ws.get("branch") });
    if let Some(closed) = closed {
        result["closedChange"] = json!({ "number": closed["number"], "url": closed["url"] });
    }
    Ok(Ok(result))
}

/// `setArchived(id, false)` after a hand-off that could not start: the workstream shows again.
pub async fn restore(db: &PgPool, workstream_id: &str, actor_id: &str) -> anyhow::Result<()> {
    append(db, workstream_id, &[("workstream.unarchived", json!({ "reason": "restored by user" }))], actor_id).await
}

/// Run one of [`COMMANDS`].
pub async fn execute(reach: &Reach<'_>, command: &autopilot_contracts::commands::CommandInput, actor_id: &str) -> anyhow::Result<Value> {
    use autopilot_contracts::commands::CommandInput;
    let outcome = match command {
        CommandInput::WorkstreamArchive(input) => archive(reach, &input.workstream_id, actor_id, "archived by user", None).await?,
        CommandInput::WorkstreamUnpushedDiscard(input) => discard_unpushed(reach, &input.workstream_id, actor_id).await?,
        CommandInput::WorkstreamUnpushedRetry(input) => retry_unpushed(reach, &input.workstream_id, actor_id).await?,
        CommandInput::WorkstreamMarkReady(input) => mark_ready(reach, &input.workstream_id, actor_id).await?,
        CommandInput::WorkstreamFixConflicts(input) => fix_conflicts(reach, &input.workstream_id, actor_id).await?,
        CommandInput::WorkstreamOpenChange(input) => {
            let payload = OpenChange { title: input.title.clone(), body: input.body.clone(), draft: input.draft, provider: input.provider.clone() };
            open_change(reach, &input.workstream_id, payload, actor_id).await?
        }
        CommandInput::WorkstreamIntegrate(input) => crate::domain::integration::integrate(reach, &input.workstream_id, actor_id).await?,
        CommandInput::ApprovalResolve(input) => return crate::domain::approval_resolution::execute(reach, input, actor_id).await,
        _ => anyhow::bail!("this command does not run in the workstream lifecycle"),
    };
    Ok(match outcome {
        Ok(result) => crate::domain::commands::done(result),
        Err(error) => crate::domain::commands::refused(error),
    })
}

/// The workstream's change request as a forge reads it.
struct LinkedChange {
    provider: Provider,
    repo: Value,
    number: i64,
}

/// What `markChangeRequestReady` and `fixConflicts` both check first; the refusal wording is each caller's.
async fn linked_for(reach: &Reach<'_>, ws: &Row, no_remote: &str, no_number: &str) -> anyhow::Result<Result<LinkedChange, String>> {
    let Some(repo_id) = present(ws, "repo_id") else { return Ok(Err("No repository linked to this workstream".into())) };
    let repo = row(reach.db, "repos", repo_id).await?;
    let Some((repo, remote_url)) = repo.and_then(|repo| present(&repo, "remote_url").map(str::to_string).map(|url| (repo, url))) else {
        return Ok(Err(no_remote.into()));
    };
    let Some(number) = change_request_number(ws.get("pr_number").and_then(Value::as_f64), present(ws, "pr_url")) else { return Ok(Err(no_number.into())) };
    let provider = provider_of(reach.host, ws, &repo, None);
    let slug = parse_repo_slug(Some(&remote_url)).map_or_else(|| repo.get("name").cloned().unwrap_or(Value::Null), Value::String);
    Ok(Ok(LinkedChange { provider, repo: json!({ "slug": slug, "remoteUrl": remote_url }), number }))
}

fn unavailable(label: &str, status: &Value) -> Option<String> {
    (!js::truthy(status.get("available"))).then(|| format!("{label} is unavailable: {}", js::to_string(status.get("detail")).unwrap_or_else(|| "undefined".into())))
}

/// `markChangeRequestReady`: take the linked draft out of draft state on the forge.
pub async fn mark_ready(reach: &Reach<'_>, workstream_id: &str, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let Some(ws) = row(reach.db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let linked = match linked_for(reach, &ws, "This repository has no remote with a draft change request", "This workstream has a change-request link but no PR/MR number.").await? {
        Ok(linked) => linked,
        Err(error) => return Ok(Err(error)),
    };
    let label = linked.provider.label().to_string();
    let status = detect(reach.host, &linked.provider).await.map_err(|error| anyhow::anyhow!(error))?;
    if let Some(error) = unavailable(&label, &status) {
        return Ok(Err(error));
    }
    let Provider::Forge(forge) = &linked.provider else { return Ok(Err(format!("{label} does not support change requests"))) };
    if !js::truthy(status.pointer("/capabilities/changeRequests")) {
        return Ok(Err(format!("{label} does not support change requests")));
    }
    let change = match reach.host.forge_call(&forge.id, "markChangeRequestReady", json!([{ "repo": linked.repo, "number": linked.number }])).await {
        Ok(change) => change,
        Err(error) => return Ok(Err(error.message)),
    };
    append(reach.db, workstream_id, &[("change.observed", json!({ "status": change }))], actor_id).await?;
    append(reach.db, workstream_id, &[("change.ready", json!({ "provider": change["provider"], "number": change["number"], "url": change["url"] }))], actor_id).await?;
    let field = |key: &str| js::to_string(change.get(key)).unwrap_or_else(|| "undefined".into());
    let message = format!("Marked {} #{} ready for review.", field("provider"), field("number"));
    Ok(Ok(json!({ "change": change, "message": message })))
}

/// `fixConflicts`: a follow-up run whose job is to make the conflicting branch mergeable again.
pub async fn fix_conflicts(reach: &Reach<'_>, workstream_id: &str, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let linked = match linked_for(reach, &ws, "This repository has no remote change request to fix", "This workstream has no change request; open one before resolving conflicts.").await? {
        Ok(linked) => linked,
        Err(error) => return Ok(Err(error)),
    };
    let label = linked.provider.label().to_string();
    let status = detect(reach.host, &linked.provider).await.map_err(|error| anyhow::anyhow!(error))?;
    if let Some(error) = unavailable(&label, &status) {
        return Ok(Err(error));
    }
    let Provider::Forge(forge) = &linked.provider else { return Ok(Err("The provider no longer reports a conflict (state: unknown).".into())) };
    let live = match reach.host.forge_call(&forge.id, "getChangeRequest", json!([linked.repo, linked.number])).await {
        Ok(live) => live,
        Err(error) => return Ok(Err(error.message)),
    };
    let noun = forge.change_noun.clone().unwrap_or_else(|| "pull request".into());
    if js::truthy(live.get("merged")) {
        return Ok(Err(format!("This {noun} is already merged; sync the merged change instead.")));
    }
    let state = live.get("mergeableState").and_then(Value::as_str).unwrap_or_default().to_string();
    let readiness = readiness_of(false, live.get("draft") == Some(&Value::Bool(true)), live.get("mergeable").and_then(Value::as_bool), &state);
    if readiness != ChangeRequestReadiness::Conflict {
        return Ok(Err(format!("The provider no longer reports a conflict (state: {}).", if state.is_empty() { "unknown" } else { &state })));
    }
    let latest: Option<(String, Option<String>)> =
        sqlx::query_as("select id, status from runs where workstream_id = $1 order by created_at desc limit 1").bind(workstream_id).fetch_optional(db).await?;
    if latest.as_ref().is_some_and(|(_, status)| matches!(status.as_deref(), Some("pending_approval" | "queued" | "leased" | "running"))) {
        return Ok(Err("This workstream already has a run in progress. Wait for it to finish before resolving conflicts.".into()));
    }
    let base = present(&ws, "base_branch").unwrap_or("main").to_string();
    let number = linked.number;
    let mut prompt = vec![
        format!("The {noun} #{number} for this workstream conflicts with the latest {base}."),
        "This is an Autopilot merge-conflict run. Resolve the conflict on this branch:".to_string(),
        format!("1. Fetch the latest base with `git fetch origin +refs/heads/{base}:refs/remotes/origin/{base}`."),
    ];
    if present(&ws, "workspace_mode") == Some("forge") {
        prompt.push(format!("   If the forge refuses that fetch, carry on: `origin/{base}` was fetched when this run started."));
    }
    prompt.extend([
        format!("2. Start the merge without committing it: `git merge --no-ff --no-commit origin/{base}`."),
        "3. Resolve every conflicted file, then stage the resolved files with `git add`. Do not leave conflict markers.".to_string(),
        "4. Run the checks that cover the resolved files.".to_string(),
        format!("Do not commit, push, rebase or reset, and do not merge the {noun}. The platform creates the merge commit (so it has both parents) and pushes the branch when this run finishes."),
        "If a conflict cannot be resolved, run `git merge --abort`, leave the tree clean, and report the conflicting paths and both sides of each conflict.".to_string(),
    ]);
    let prompt = prompt.join("\n");
    let previous = latest.map(|(id, _)| id);
    let mut message = json!({ "text": prompt, "attachments": [] });
    if let Some(previous) = previous {
        message["runId"] = json!(previous);
    }
    append(db, workstream_id, &[("user.message", message)], actor_id).await?;
    let mut result = match crate::domain::tasks::start_continuation(db, workstream_id, &prompt, actor_id, &[], "conflict_fix").await? {
        Ok(started) => started,
        Err(error) => return Ok(Err(error)),
    };
    if let Some(fields) = result.as_object_mut() {
        fields.insert("attachments".into(), json!([]));
        fields.insert("queued".into(), json!(false));
        fields.insert("conflictFix".into(), json!(true));
        fields.insert("provider".into(), json!(forge.id));
        fields.insert("number".into(), json!(number));
    }
    Ok(Ok(result))
}

/// What the agent's `autopilot pr open` sends (`requestOpenChange`'s reading of the body).
#[derive(Default)]
pub struct ChangeRequestInput {
    pub title: Option<String>,
    pub body: Option<String>,
    pub description: Option<String>,
    pub draft: bool,
    pub reproduced: Option<String>,
    pub follow_ups: Option<Value>,
}

impl ChangeRequestInput {
    pub fn from_body(body: &Map<String, Value>) -> ChangeRequestInput {
        let string = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_string);
        ChangeRequestInput {
            title: string("title"),
            body: string("body"),
            description: string("description"),
            draft: body.get("draft") == Some(&Value::Bool(true)),
            reproduced: string("reproduced"),
            follow_ups: body.get("followUps").cloned(),
        }
    }
}

/// `investigationPullRequestBlock`: a ticket's investigation run never opens a pull request.
fn investigation_pull_request_block(task: Option<&Row>, workstream_id: &str) -> Option<&'static str> {
    let investigation = crate::domain::repeat_report::investigation_from_row(task?);
    (investigation.get("workstreamId").and_then(Value::as_str) == Some(workstream_id)).then_some(
        "This is the ticket's investigation run: it writes why the earlier fixes didn't hold and changes no code. The engineering run opens the pull request.",
    )
}

/// `requestChange`: the agent's pull-request title and description, recorded
/// for the completion to open once the platform has committed the run's work.
/// A `CommandResult`: `Err` is the refusal.
pub async fn request_change(reach: &Reach<'_>, token: &str, input: ChangeRequestInput) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let finished = "The run has already finished; it cannot accept a pull request request";
    let run = match crate::domain::agent_tools::tool_run(db, token, finished, Some("pr.open")).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal.error)),
    };
    let ws = &run.ws;
    let ticket = match present(ws, "project_task_id") {
        Some(id) => row(db, "project_tasks", id).await?,
        None => None,
    };
    if let Some(block) = investigation_pull_request_block(ticket.as_ref(), &run.workstream_id) {
        return Ok(Err(block.into()));
    }
    if let Some(open) = ticket.as_ref().and_then(crate::domain::discovery::discovery_from_row).filter(|discovery| discovery.open) {
        return Ok(Err(format!("Discovery is open on this ticket ({}). Nothing is implemented or delivered until the user decides.", open.label)));
    }
    if let Some(url) = ws.get("pr_url").filter(|url| js::truthy(Some(url))) {
        let url = js::to_string(Some(url)).unwrap_or_default();
        return Ok(Ok(json!({ "status": "already_open", "url": url, "message": format!("A change request is already open: {url}") })));
    }
    let Some(repo_id) = present(ws, "repo_id") else { return Ok(Err("No repository is linked to this workstream".into())) };
    let repo = row(db, "repos", repo_id).await?.filter(|repo| present(repo, "remote_url").is_some());
    let Some(repo) = repo else { return Ok(Err("This repository has no remote — there is nowhere to open a change request".into())) };
    let provider = provider_of(reach.host, ws, &repo, None);
    let label = provider.label().to_string();
    let status = detect(reach.host, &provider).await.map_err(|error| anyhow::anyhow!(error))?;
    if !js::truthy(status.get("available")) {
        return Ok(Err(format!("{label} is unavailable: {}", js::to_string(status.get("detail")).unwrap_or_else(|| "undefined".into()))));
    }
    if !js::truthy(status.pointer("/capabilities/changeRequests")) {
        return Ok(Err(format!("{label} does not support change requests")));
    }
    let title = js::trim(input.title.as_deref().unwrap_or_default()).to_string();
    if title.is_empty() {
        return Ok(Err("A pull request title is required".into()));
    }
    let section = match crate::domain::discovery::prove_reproduction(db, present(ws, "project_task_id"), input.reproduced.as_deref()).await? {
        Ok(section) => section,
        Err(problem) => return Ok(Err(problem)),
    };
    let described = js::trim(input.body.as_deref().or(input.description.as_deref()).unwrap_or_default()).to_string();
    let body = match section {
        Some(section) => [described, section].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n"),
        None => described,
    };
    let follow_ups: Vec<String> = match &input.follow_ups {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let follow_ups = clean_follow_ups(&follow_ups);
    let mut args = json!({ "title": title, "body": body, "draft": input.draft });
    if !follow_ups.is_empty() {
        args["followUps"] = json!(follow_ups);
    }
    let events = [
        (
            "tool.call",
            json!({
                "runId": run.run_id,
                "name": "open_pull_request",
                "args": args,
                "ok": true,
                "output": "queued — the platform pushes the branch and opens it when the run finishes",
            }),
        ),
        ("change.requested", json!({ "runId": run.run_id, "title": title, "body": body, "draft": input.draft, "followUps": follow_ups })),
    ];
    append(db, &run.workstream_id, &events, "worker").await?;
    Ok(Ok(json!({
        "status": "deferred",
        "provider": provider.id(),
        "title": title,
        "draft": input.draft,
        "followUps": follow_ups,
        "message": "Pull request details recorded. The platform pushes the branch and opens it when the run finishes; if either fails, the next run is told why.",
    })))
}
