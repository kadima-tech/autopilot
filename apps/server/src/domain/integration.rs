use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::change_request::{change_request_number, is_conflicting_merge_state, is_mergeable_merge_state};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};

use crate::domain::change_request::advance_project_task_for_delivery;
use crate::domain::change_sync::{observe, read_change};
use crate::domain::hosted_commands::{Core, Reach};
use crate::domain::providers::parse_repo_slug;
use crate::domain::repo_manager::{has_ref, is_ancestor, mirror_path, rev_parse, Mirrors, GIT_NETWORK_TIMEOUT_MS};
use crate::domain::workflow_dispatch::{deliver_workflow_event, WorkflowEvent};
use crate::domain::workstream_lifecycle::{append, detect, engineering_node_id, provider_of, record_change_failure, release_checkouts, row, text, Row};
use crate::plugin_host::Provider;
use crate::stream;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationAction {
    LocalFastForward,
    MergePr,
    SyncThenMergePr,
    SyncMergedPr,
    Refuse,
}

impl IntegrationAction {
    pub fn as_str(self) -> &'static str {
        match self {
            IntegrationAction::LocalFastForward => "local-fast-forward",
            IntegrationAction::MergePr => "merge-pr",
            IntegrationAction::SyncThenMergePr => "sync-then-merge-pr",
            IntegrationAction::SyncMergedPr => "sync-merged-pr",
            IntegrationAction::Refuse => "refuse",
        }
    }
}

pub struct IntegrationInput<'a> {
    pub push: bool,
    pub change_requests: bool,
    pub has_change_request: bool,
    pub mergeable_state: Option<&'a str>,
    pub draft: bool,
    pub local_base_sha: Option<&'a str>,
    pub remote_base_sha: Option<&'a str>,
    pub mirror: bool,
}

pub struct IntegrationDecision {
    pub action: IntegrationAction,
    pub reason: String,
}

fn decided(action: IntegrationAction, reason: impl Into<String>) -> IntegrationDecision {
    IntegrationDecision { action, reason: reason.into() }
}

pub fn decide_integration(input: &IntegrationInput<'_>) -> IntegrationDecision {
    use IntegrationAction::*;
    if input.has_change_request && !input.change_requests {
        return decided(Refuse, "This workstream is linked to a change request, but the selected provider cannot merge change requests. Merge it on the provider or re-open it with a supported provider.");
    }
    if !input.push && !input.change_requests {
        return decided(LocalFastForward, "No remote review provider is configured; fast-forward the local mirror base branch.");
    }
    if !input.change_requests {
        return decided(Refuse, "This provider cannot merge change requests. Push and merge the branch on the provider, then sync the mirror.");
    }
    if !input.has_change_request {
        return decided(Refuse, "This repository has a remote provider but no change request. Open a pull request first, then merge it.");
    }
    if input.mirror && input.remote_base_sha.is_none() {
        return decided(Refuse, "The remote base branch could not be read after fetching from origin. Refusing to guess whether it moved.");
    }
    let state = input.mergeable_state.unwrap_or("unknown").to_lowercase();
    if state == "merged" {
        return decided(SyncMergedPr, "The provider reports this change request already merged; advance the local mirror to the merged base instead of merging it again.");
    }
    if input.draft || state == "draft" {
        return decided(Refuse, "The change request is still a draft; mark it ready for review before merging.");
    }
    if is_conflicting_merge_state(Some(&state)) {
        return decided(Refuse, "The change request is conflicting on the provider; resolve the conflict before merging.");
    }
    if !is_mergeable_merge_state(Some(&state)) {
        return decided(Refuse, format!("The change request is not mergeable (state: {state}); resolve it on the provider before merging."));
    }
    if !input.mirror {
        return decided(MergePr, "The change request is mergeable; its branch lives on the forge, so there is no mirror to sync.");
    }
    match input.local_base_sha {
        None => decided(SyncThenMergePr, "The local mirror has no base branch; sync it from origin before merging the change request."),
        Some(local) if Some(local) != input.remote_base_sha => {
            decided(SyncThenMergePr, "The local mirror base is out of sync with origin; sync it from origin before merging the change request.")
        }
        Some(_) => decided(MergePr, "The change request is mergeable and the local mirror matches origin."),
    }
}

fn present<'a>(row: &'a Row, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

fn mirrors<'a>(reach: &'a Reach<'a>) -> Mirrors<'a> {
    Mirrors { db: reach.db, data_dir: reach.data_dir, hub: reach.hub, network_timeout_ms: GIT_NETWORK_TIMEOUT_MS }
}

fn settle_delay() -> Duration {
    let configured = std::env::var("AUTOPILOT_CHANGE_SETTLE_MS").ok().and_then(|value| value.trim().parse::<u64>().ok());
    Duration::from_millis(configured.unwrap_or(1000))
}

/// Forges answer `mergeable: null` while they recompute after a push, so read until the state is known.
async fn read_settled_change(reach: &Reach<'_>, forge: &str, repo: &Value, number: i64) -> Result<Value, String> {
    let read = || async { reach.host.forge_call(forge, "getChangeRequest", json!([repo, number])).await.map_err(|error| error.message) };
    let mut change = read().await?;
    for _ in 1..6 {
        let state = change.get("mergeableState").and_then(Value::as_str).unwrap_or_default();
        if !state.is_empty() && state != "unknown" {
            return Ok(change);
        }
        tokio::time::sleep(settle_delay()).await;
        change = read().await?;
    }
    Ok(change)
}

/// Whether pushing the mirror's branch would leave the change at another commit than the reviewed one.
async fn pushes_unreviewed(mirror: &Path, branch: &str, reviewed: &str, head: Option<&str>) -> Option<String> {
    let mine = rev_parse(mirror, &format!("refs/heads/{branch}")).await.ok();
    let moved_on = match head {
        Some(head) if head != reviewed => !is_ancestor(mirror, head, reviewed).await,
        _ => false,
    };
    if moved_on {
        return unreviewed(Some(reviewed), head);
    }
    match mine.as_deref() {
        Some(mine) if mine != reviewed && is_ancestor(mirror, reviewed, mine).await => unreviewed(Some(reviewed), Some(mine)),
        _ => None,
    }
}

fn unreviewed(reviewed_head: Option<&str>, head: Option<&str>) -> Option<String> {
    let reviewed = reviewed_head?;
    (head != Some(reviewed)).then(|| format!("The head is {} but the review approved {reviewed}; refusing to merge commits it did not review.", head.unwrap_or("unknown")))
}

pub async fn integrate(reach: &Reach<'_>, workstream_id: &str, actor_id: &str, reviewed_head: Option<&str>) -> Result<Result<Value, String>> {
    let db = reach.db;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let Some(repo_id) = present(&ws, "repo_id").map(str::to_string) else { return Ok(Err("No repository linked to this workstream".into())) };
    let Some(repo) = row(db, "repos", &repo_id).await? else { return Ok(Err("Unknown repository".into())) };
    let provider = provider_of(reach.host, &ws, &repo, None);
    let label = provider.label().to_string();
    let status = detect(reach.host, &provider).await.map_err(|error| anyhow::anyhow!(error))?;
    if !js::truthy(status.get("available")) {
        return Ok(Err(format!("{label} is unavailable: {}", js::to_string(status.get("detail")).unwrap_or_else(|| "undefined".into()))));
    }
    let push = js::truthy(status.pointer("/capabilities/push"));
    let change_requests = js::truthy(status.pointer("/capabilities/changeRequests"));
    let has_change_request = js::truthy(ws.get("pr_url")) || js::truthy(ws.get("pr_number"));
    let pr_number = change_request_number(ws.get("pr_number").and_then(Value::as_f64), ws.get("pr_url").and_then(Value::as_str));
    let remote_url = present(&repo, "remote_url").map(str::to_string);
    let slug = parse_repo_slug(remote_url.as_deref());
    let repo_ref = json!({ "slug": slug.map_or_else(|| repo.get("name").cloned().unwrap_or(Value::Null), Value::String), "remoteUrl": remote_url });
    let mirror = mirror_path(reach.data_dir, &repo_id);
    let forge_mode = present(&ws, "workspace_mode") == Some("forge");
    let base_branch = js::to_string(ws.get("base_branch")).unwrap_or_else(|| "null".into());
    let branch = text(&ws, "branch");
    let base_ref = format!("refs/heads/{base_branch}");

    let mut remote_base_sha: Option<String> = None;
    if change_requests && !forge_mode {
        let Some(remote_url) = &remote_url else { return Ok(Err("This repository has a review provider but no remote URL to fetch".into())) };
        match mirrors(reach).fetch_base(&mirror, remote_url, &base_branch).await {
            Ok((sha, _)) => remote_base_sha = Some(sha),
            Err(error) => return Ok(Err(format!("Could not fetch origin/{base_branch}: {}", error.message()))),
        }
    }
    let local_base_sha = if !forge_mode && has_ref(&mirror, &base_ref).await {
        match rev_parse(&mirror, &base_ref).await {
            Ok(sha) => Some(sha),
            Err(error) => return Ok(Err(format!("Could not read local {base_branch}: {error}"))),
        }
    } else {
        None
    };

    let mut change: Option<Value> = None;
    if has_change_request && change_requests {
        let Some(number) = pr_number else {
            return Ok(Err("This workstream has a change request link but no PR/MR number. Re-open the change request so it can be read from the provider.".into()));
        };
        let Some(remote) = &remote_url else { return Ok(Err("This repository has no remote to push the workstream branch to".into())) };
        let Provider::Forge(forge) = &provider else { return Ok(Err(format!("{label} does not support change requests"))) };
        let settled: Result<Value, String> = async {
            let mut settled = if forge_mode {
                read_settled_change(reach, &forge.id, &repo_ref, number).await?
            } else {
                reach.host.forge_call(&forge.id, "getChangeRequest", json!([repo_ref, number])).await.map_err(|error| error.message)?
            };
            if !js::truthy(settled.get("merged")) && !forge_mode {
                if let Some(reviewed) = reviewed_head {
                    if let Some(refused) = pushes_unreviewed(&mirror, &branch, reviewed, settled.get("headSha").and_then(Value::as_str)).await {
                        observe(db, &ws, &settled, "system").await.map_err(|error| format!("{error:#}"))?;
                        return Err(refused);
                    }
                }
                let path = mirror.to_string_lossy().to_string();
                let at_the_reviewed_head = reviewed_head.is_some() && settled.get("headSha").and_then(Value::as_str) == reviewed_head;
                if !at_the_reviewed_head {
                    reach.host.forge_call(&forge.id, "push", json!([path, branch, remote, branch])).await.map_err(|error| error.message)?;
                }
                settled = read_settled_change(reach, &forge.id, &repo_ref, number).await?;
                if at_the_reviewed_head {
                    return Ok(settled);
                }
                if let Some(head) = settled.get("headBranch").and_then(Value::as_str).filter(|head| !head.is_empty() && *head != branch).map(str::to_string) {
                    reach.host.forge_call(&forge.id, "push", json!([path, branch, remote, head])).await.map_err(|error| error.message)?;
                    settled = read_settled_change(reach, &forge.id, &repo_ref, number).await?;
                }
            }
            Ok(settled)
        }
        .await;
        match settled {
            Ok(settled) => change = Some(settled),
            Err(error) => return Ok(Err(error)),
        }
    }

    let decision = decide_integration(&IntegrationInput {
        push,
        change_requests,
        has_change_request,
        mergeable_state: change.as_ref().and_then(|change| change.get("mergeableState")).and_then(Value::as_str),
        draft: change.as_ref().and_then(|change| change.get("draft")) == Some(&Value::Bool(true)),
        local_base_sha: local_base_sha.as_deref(),
        remote_base_sha: remote_base_sha.as_deref(),
        mirror: !forge_mode,
    });
    let action = decision.action;
    match action {
        IntegrationAction::Refuse => return Ok(Err(decision.reason)),
        IntegrationAction::SyncMergedPr => return reconcile_merged_change(reach, workstream_id, actor_id, change.as_ref()).await,
        IntegrationAction::LocalFastForward => {
            if reviewed_head.is_some() {
                let head = rev_parse(&mirror, &format!("refs/heads/{branch}")).await.ok();
                if let Some(refused) = unreviewed(reviewed_head, head.as_deref()) {
                    return Ok(Err(refused));
                }
            }
            let before = local_base_sha.clone();
            let advanced = async {
                mirrors(reach).fast_forward(&mirror, &branch, &base_branch).await.map_err(|error| error.message())?;
                rev_parse(&mirror, &base_ref).await
            }
            .await;
            return Ok(match advanced {
                Ok(after) if !after.is_empty() && Some(&after) != before.as_ref() => {
                    record_integrated(reach, &ws, &after, actor_id).await?;
                    Ok(json!({ "branch": ws.get("base_branch"), "sha": after, "action": action.as_str() }))
                }
                Ok(_) => Err(format!("{base_branch} did not advance; nothing was integrated.")),
                Err(error) => Err(error),
            });
        }
        IntegrationAction::MergePr | IntegrationAction::SyncThenMergePr => {}
    }

    let (Some(change), Some(number), Provider::Forge(forge)) = (change, pr_number, &provider) else {
        return Ok(Err("The change request could not be read from the provider; refusing to merge.".into()));
    };
    if action == IntegrationAction::SyncThenMergePr {
        if let Some(remote) = remote_base_sha.as_deref().filter(|remote| local_base_sha.as_deref() != Some(*remote)) {
            if let Some(local) = &local_base_sha {
                if !is_ancestor(&mirror, local, remote).await {
                    return Ok(Err(format!(
                        "Local {base_branch} has commits that are not on origin/{base_branch}; reconcile them before merging (refusing to discard local work)."
                    )));
                }
            }
            if let Err(error) = mirrors(reach).fast_forward(&mirror, remote, &base_branch).await {
                return Ok(Err(error.message()));
            }
        }
    }
    if let Some(refused) = unreviewed(reviewed_head, change.get("headSha").and_then(Value::as_str)) {
        observe(db, &ws, &change, "system").await?;
        return Ok(Err(refused));
    }
    let request = json!({ "repo": repo_ref, "number": number, "sha": change.get("headSha") });
    let merged = match reach.host.forge_call(&forge.id, "mergeChangeRequest", json!([request])).await {
        Ok(merged) => merged,
        Err(error) => return Ok(Err(error.message)),
    };
    if !js::truthy(merged.get("merged")) {
        let message = js::to_string(merged.get("message")).unwrap_or_else(|| "undefined".into());
        return Ok(Err(format!("{label} did not merge the change request: {message}")));
    }
    let merged_sha = merged.get("sha").and_then(Value::as_str).map(str::to_string);
    if forge_mode {
        let sha = merged_sha.clone().unwrap_or_default();
        let commit = merged_sha.clone().map(Value::String).or_else(|| change.get("mergeCommitSha").filter(|sha| !sha.is_null()).cloned()).unwrap_or(Value::Null);
        record_merged_change(reach, &ws, Some(&change), &sha, actor_id, Some(commit)).await?;
        return Ok(Ok(json!({ "branch": ws.get("base_branch"), "sha": sha, "mergedSha": sha, "action": action.as_str() })));
    }
    let Some(remote) = &remote_url else { return Ok(Err("The repository remote disappeared during integration".into())) };
    let target_after = match mirrors(reach).fetch_base(&mirror, remote, &base_branch).await {
        Ok((sha, _)) => sha,
        Err(error) => return Ok(Err(error.message())),
    };
    if target_after.is_empty() || Some(&target_after) == remote_base_sha.as_ref() {
        return Ok(Err(format!("{label} reported a merge, but origin/{base_branch} did not advance. The local mirror was not changed.")));
    }
    if let Err(error) = mirrors(reach).fast_forward(&mirror, &target_after, &base_branch).await {
        return Ok(Err(error.message()));
    }
    let local_after = rev_parse(&mirror, &base_ref).await.unwrap_or_default();
    if local_after != target_after {
        return Ok(Err(format!("The provider merged, but the local {base_branch} mirror did not advance to the merged sha.")));
    }
    let merged_sha = merged_sha.unwrap_or_else(|| target_after.clone());
    record_merged_change(reach, &ws, Some(&change), &target_after, actor_id, Some(Value::String(merged_sha.clone()))).await?;
    Ok(Ok(json!({ "branch": ws.get("base_branch"), "sha": target_after, "mergedSha": merged_sha, "action": action.as_str() })))
}

pub async fn reconcile_merged_change(reach: &Reach<'_>, workstream_id: &str, actor_id: &str, change: Option<&Value>) -> Result<Result<Value, String>> {
    let db = reach.db;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    if present(&ws, "status") == Some("done") {
        return Ok(Ok(json!({ "branch": ws.get("base_branch"), "action": "already-done" })));
    }
    let active: i64 = sqlx::query_scalar("select count(*) from runs where workstream_id = $1 and status in ('queued','leased','running','recovering')")
        .bind(workstream_id)
        .fetch_one(db)
        .await?;
    if active > 0 {
        return Ok(Err("A run is still active; wait for it to finish before syncing the merged change request.".into()));
    }
    let Some(repo_id) = present(&ws, "repo_id").map(str::to_string) else { return Ok(Err("No repository linked to this workstream".into())) };
    let Some(repo) = row(db, "repos", &repo_id).await? else { return Ok(Err("Unknown repository".into())) };
    let Some(remote_url) = present(&repo, "remote_url").map(str::to_string) else { return Ok(Err("This repository has no remote to sync from".into())) };
    let base_branch = js::to_string(ws.get("base_branch")).unwrap_or_else(|| "null".into());
    if present(&ws, "workspace_mode") == Some("forge") {
        let sha = change.and_then(|change| change.get("mergeCommitSha")).and_then(Value::as_str).unwrap_or_default().to_string();
        record_merged_change(reach, &ws, change, &sha, actor_id, None).await?;
        return Ok(Ok(json!({ "branch": ws.get("base_branch"), "sha": sha, "action": "sync-merged-pr" })));
    }
    let mirror = mirror_path(reach.data_dir, &repo_id);
    let fetched = match mirrors(reach).fetch_base(&mirror, &remote_url, &base_branch).await {
        Ok((sha, _)) => sha,
        Err(error) => return Ok(Err(error.message())),
    };
    let field = |key: &str| change.and_then(|change| change.get(key)).and_then(Value::as_str).filter(|value| !value.is_empty());
    let provider_name = change.and_then(|change| js::to_string(change.get("provider"))).unwrap_or_else(|| "undefined".into());
    if field("baseSha") == Some(fetched.as_str()) {
        return Ok(Err(format!("{provider_name} reports the change request merged, but origin/{base_branch} has not advanced yet; retrying shortly.")));
    }
    if let Some(commit) = field("mergeCommitSha") {
        if !is_ancestor(&mirror, commit, &fetched).await {
            return Ok(Err(format!(
                "{provider_name} reports the change request merged, but origin/{base_branch} does not contain the merge commit yet; retrying shortly."
            )));
        }
    }
    if let Err(error) = mirrors(reach).fast_forward(&mirror, &fetched, &base_branch).await {
        return Ok(Err(error.message()));
    }
    let local_after = rev_parse(&mirror, &format!("refs/heads/{base_branch}")).await.unwrap_or_default();
    if local_after != fetched {
        return Ok(Err(format!("The provider merged, but the local {base_branch} mirror did not advance to {fetched}.")));
    }
    record_merged_change(reach, &ws, change, &fetched, actor_id, None).await?;
    Ok(Ok(json!({ "branch": ws.get("base_branch"), "sha": fetched, "action": "sync-merged-pr" })))
}

async fn record_merged_change(reach: &Reach<'_>, ws: &Row, change: Option<&Value>, sha: &str, actor_id: &str, merge_commit_sha: Option<Value>) -> Result<()> {
    if let Some(Value::Object(change)) = change {
        let mut status: Map<String, Value> = change.clone();
        let provider = change.get("provider").and_then(Value::as_str).unwrap_or_default();
        let merged_state = reach.host.forges().into_iter().find(|forge| forge.id == provider).and_then(|forge| forge.merged_state).unwrap_or_else(|| "closed".into());
        status.insert("state".into(), json!(merged_state));
        status.insert("merged".into(), json!(true));
        status.insert("draft".into(), json!(false));
        status.insert("mergeable".into(), json!(true));
        status.insert("mergeableState".into(), json!("merged"));
        if let Some(commit) = merge_commit_sha {
            status.insert("mergeCommitSha".into(), commit);
        }
        append(reach.db, &text(ws, "id"), &[("change.observed", json!({ "status": status }))], actor_id).await?;
    }
    record_integrated(reach, ws, sha, actor_id).await
}

async fn record_integrated(reach: &Reach<'_>, ws: &Row, sha: &str, actor_id: &str) -> Result<()> {
    let workstream_id = text(ws, "id");
    append(reach.db, &workstream_id, &[("workstream.integrated", json!({ "branch": ws.get("base_branch"), "sha": sha }))], actor_id).await?;
    if advance_project_task_for_delivery(reach.db, present(ws, "project_task_id"), "done").await? {
        let mut conn = reach.db.acquire().await?;
        stream::publish_hint(&mut conn, StreamHintKind::Board).await?;
    }
    publish_merged_event(reach, ws, sha).await?;
    release_checkouts(reach, ws).await
}

async fn publish_merged_event(reach: &Reach<'_>, ws: &Row, sha: &str) -> Result<()> {
    let workstream_id = text(ws, "id");
    let project_id = text(ws, "project_id");
    let delivered = async {
        let remote_url: Option<Option<String>> = match present(ws, "repo_id") {
            Some(repo_id) => sqlx::query_scalar("select remote_url from repos where id = $1").bind(repo_id).fetch_optional(reach.db).await?,
            None => None,
        };
        let source_node_id = engineering_node_id(reach.db, &project_id).await?;
        let mut payload = Map::new();
        payload.insert("id".into(), json!(workstream_id));
        payload.insert("workstreamId".into(), json!(workstream_id));
        if let Some(task) = present(ws, "project_task_id") {
            payload.insert("taskId".into(), json!(task));
        }
        payload.insert("title".into(), json!(text(ws, "title")));
        payload.insert("number".into(), json!(change_request_number(ws.get("pr_number").and_then(Value::as_f64), ws.get("pr_url").and_then(Value::as_str))));
        payload.insert("url".into(), ws.get("pr_url").cloned().unwrap_or(Value::Null));
        payload.insert("head".into(), ws.get("branch").cloned().unwrap_or(Value::Null));
        payload.insert("base".into(), json!(present(ws, "base_branch").unwrap_or("main")));
        payload.insert("remoteUrl".into(), json!(remote_url.flatten()));
        payload.insert("sha".into(), json!(sha));
        let event = WorkflowEvent { project_id: project_id.clone(), kind: "pr.merged".into(), source_node_id, payload: Value::Object(payload) };
        deliver_workflow_event(reach, None, &event).await.map(drop)
    }
    .await;
    if let Err(error) = delivered {
        let last: Option<String> = sqlx::query_scalar("select id from runs where workstream_id = $1 order by created_at desc limit 1").bind(&workstream_id).fetch_optional(reach.db).await?;
        if let Some(run_id) = last {
            record_change_failure(reach.db, &run_id, &workstream_id, &format!("pr.merged could not be delivered to the workflow: {error:#}"), true).await?;
        }
    }
    Ok(())
}

const DEFAULT_SYNC_MS: u64 = 30_000;

fn sync_interval() -> Option<Duration> {
    let configured = std::env::var("AUTOPILOT_CHANGE_SYNC_MS").ok().and_then(|value| value.trim().parse::<f64>().ok()).filter(|ms| ms.is_finite() && *ms >= 0.0);
    let ms = configured.map_or(DEFAULT_SYNC_MS, |ms| ms as u64);
    (ms > 0).then(|| Duration::from_millis(ms))
}

pub fn start_change_sync(core: Core) {
    let Some(interval) = sync_interval() else { return };
    crate::profile_scope::spawn(async move {
        let mut reported: HashMap<String, String> = HashMap::new();
        loop {
            if let Err(error) = sync_all(&core, &mut reported).await {
                eprintln!("[server] change-request poll failed: {error:#}");
            }
            tokio::time::sleep(interval).await;
        }
    });
}

fn report(reported: &mut HashMap<String, String>, workstream_id: &str, error: String) {
    if reported.get(workstream_id) == Some(&error) {
        return;
    }
    eprintln!("[server] could not sync change request for {workstream_id}: {error}");
    reported.insert(workstream_id.to_string(), error);
}

async fn sync_all(core: &Core, reported: &mut HashMap<String, String>) -> Result<()> {
    let reach = core.reach();
    let ids: Vec<String> = sqlx::query_scalar(
        "select id from workstreams
          where (pr_url is not null or pr_number is not null) and status <> 'done'
            and (archived = false or coalesce(pr_status->>'merged', 'false') = 'true')
          order by updated_at desc",
    )
    .fetch_all(reach.db)
    .await?;
    for id in ids {
        let change = match read_change(reach.db, reach.host, &id).await {
            Ok(Ok(change)) => change,
            Ok(Err(failure)) => {
                report(reported, &id, failure.error);
                continue;
            }
            Err(error) => {
                report(reported, &id, format!("{error:#}"));
                continue;
            }
        };
        if !js::truthy(change.get("merged")) {
            reported.remove(&id);
            continue;
        }
        match reconcile_merged_change(&reach, &id, "provider-sync", Some(&change)).await {
            Ok(Ok(_)) => {
                reported.remove(&id);
            }
            Ok(Err(error)) => report(reported, &id, error),
            Err(error) => report(reported, &id, format!("{error:#}")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = "1111111111111111111111111111111111111111";
    const REMOTE: &str = "2222222222222222222222222222222222222222";

    fn remote(state: Option<&'static str>, draft: bool, local: Option<&'static str>, remote_sha: Option<&'static str>) -> IntegrationInput<'static> {
        IntegrationInput { push: true, change_requests: true, has_change_request: true, mergeable_state: state, draft, local_base_sha: local, remote_base_sha: remote_sha, mirror: true }
    }

    #[test]
    fn a_reviewed_merge_refuses_any_head_but_the_one_reviewed() {
        assert_eq!(unreviewed(Some(LOCAL), Some(LOCAL)), None);
        assert_eq!(unreviewed(None, Some(REMOTE)), None, "a change that no review approved names no reviewed head");
        let moved = unreviewed(Some(LOCAL), Some(REMOTE)).unwrap();
        assert!(moved.contains(REMOTE) && moved.contains(LOCAL) && moved.contains("refusing to merge"), "{moved}");
        assert!(unreviewed(Some(LOCAL), None).unwrap().contains("The head is unknown"));
    }

    #[test]
    fn conflicts_drafts_and_dirty_states_are_refused() {
        let conflicting = decide_integration(&remote(Some("conflicting"), false, Some(LOCAL), Some(LOCAL)));
        assert_eq!(conflicting.action, IntegrationAction::Refuse);
        assert!(conflicting.reason.to_lowercase().contains("conflicting"));
        let draft = decide_integration(&remote(Some("clean"), true, Some(LOCAL), Some(LOCAL)));
        assert_eq!(draft.action, IntegrationAction::Refuse);
        assert!(draft.reason.contains("draft"));
        assert!(decide_integration(&remote(Some("dirty"), false, Some(LOCAL), Some(LOCAL))).reason.contains("conflict"));
    }

    #[test]
    fn the_mirror_syncs_before_a_merge_and_a_matching_one_merges() {
        assert_eq!(decide_integration(&remote(Some("mergeable"), false, Some(LOCAL), Some(REMOTE))).action, IntegrationAction::SyncThenMergePr);
        assert_eq!(decide_integration(&remote(Some("mergeable"), false, None, Some(REMOTE))).action, IntegrationAction::SyncThenMergePr);
        assert_eq!(decide_integration(&remote(Some("clean"), false, Some(LOCAL), Some(LOCAL))).action, IntegrationAction::MergePr);
        assert_eq!(decide_integration(&remote(Some("MERGED"), false, Some(LOCAL), Some(LOCAL))).action, IntegrationAction::SyncMergedPr);
        let unknown = decide_integration(&remote(None, false, Some(LOCAL), Some(LOCAL)));
        assert_eq!(unknown.reason, "The change request is not mergeable (state: unknown); resolve it on the provider before merging.");
        assert_eq!(decide_integration(&remote(Some("clean"), false, Some(LOCAL), None)).action, IntegrationAction::Refuse);
        let forge = IntegrationInput { mirror: false, ..remote(Some("clean"), false, None, None) };
        assert_eq!(decide_integration(&forge).action, IntegrationAction::MergePr);
    }

    #[test]
    fn without_a_review_provider_the_mirror_fast_forwards() {
        let local = IntegrationInput { push: false, change_requests: false, has_change_request: false, ..remote(None, false, Some(LOCAL), None) };
        assert_eq!(decide_integration(&local).action, IntegrationAction::LocalFastForward);
        let linked = IntegrationInput { has_change_request: true, ..local };
        assert_eq!(decide_integration(&linked).action, IntegrationAction::Refuse);
        let unlinked = IntegrationInput { has_change_request: false, ..remote(None, false, Some(LOCAL), Some(LOCAL)) };
        assert!(decide_integration(&unlinked).reason.contains("no change request"));
        let push_only = IntegrationInput { change_requests: false, has_change_request: false, ..remote(None, false, None, None) };
        assert!(decide_integration(&push_only).reason.starts_with("This provider cannot merge change requests."));
    }
}
