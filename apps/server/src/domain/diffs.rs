//! `GET /api/workstreams/:id/diff` and `GET /api/runs/:id/diff`, ported from
//! `apps/api/src/routes.ts`, including the mirror writes a read makes first
//! (`repo_manager::Mirrors`).
//!
//! What needs the forge plugin (a `forge` workstream's comparison, a linked
//! change request's own diff) is read through the plugin host's `forge.call`.

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::domain::repo_manager::{
    diff, diff_numstat, diff_numstat_worktree, diff_worktree, has_ref, home_path, is_ancestor, log_range, merge_base, rev_parse,
    DiffResult, Mirrors, NumstatEntry, GIT_NETWORK_TIMEOUT_MS,
};
use crate::domain::worker_hub::WorkerHub;
use crate::plugin_host::{PluginHost, Provider};

pub enum DiffAnswer {
    Json(StatusCode, Value),
}

fn answer(value: Value) -> Result<DiffAnswer, sqlx::Error> {
    Ok(DiffAnswer::Json(StatusCode::OK, value))
}

/// `emptyDiff`: no changes, and why that is known.
fn empty_diff(note: &str, base: &str, head: &str) -> Value {
    let mut diff = Map::new();
    diff.insert("patch".into(), json!(""));
    diff.insert("files".into(), json!(0));
    diff.insert("additions".into(), json!(0));
    diff.insert("deletions".into(), json!(0));
    diff.insert("commits".into(), json!([]));
    if !base.is_empty() {
        diff.insert("base".into(), json!(base));
    }
    if !head.is_empty() {
        diff.insert("head".into(), json!(head));
    }
    diff.insert("note".into(), json!(note));
    diff.insert("state".into(), json!("empty"));
    Value::Object(diff)
}

/// `unavailableDiff`: the diff could not be read, which is not "no changes".
fn unavailable_diff(note: &str, base: &str, head: &str) -> Value {
    let mut diff = empty_diff(note, base, head);
    diff["state"] = json!("unavailable");
    diff
}

/// `settleDiff`: a read comparison is `changed` or genuinely `empty`.
fn settle(payload: Value) -> Value {
    let changed = !autopilot_contracts::schema::js_trim(payload["patch"].as_str().unwrap_or_default()).is_empty()
        || payload["files"].as_u64().unwrap_or(0) > 0;
    let mut settled = Map::new();
    settled.insert("state".into(), json!(if changed { "changed" } else { "empty" }));
    if let Value::Object(fields) = payload {
        settled.extend(fields);
    }
    Value::Object(settled)
}

fn read_payload(diff: DiffResult, numstat: Vec<NumstatEntry>, commits: Value, base: Value, head: Value) -> Value {
    json!({
        "patch": diff.patch,
        "files": diff.stat.files,
        "additions": diff.stat.additions,
        "deletions": diff.stat.deletions,
        "numstat": numstat,
        "commits": commits,
        "base": base,
        "head": head,
    })
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

/// A string column as JavaScript tests it: unset and empty are both false.
fn truthy(row: &PgRow, column: &str) -> Option<String> {
    text(row, column).filter(|value| !value.is_empty())
}

async fn row(db: &PgPool, table: &str, id: &str) -> Result<Option<PgRow>, sqlx::Error> {
    sqlx::query(&format!("select * from {table} where id = $1")).bind(id).fetch_optional(db).await
}

fn has_checkout(path: &Path) -> bool {
    path.exists() && path.join(".git").exists()
}

async fn worktree_payload(worktree: &Path, base_ref: &str, base: &str, head: &str) -> Result<Value, String> {
    let diff = diff_worktree(worktree, base_ref).await?;
    let numstat = diff_numstat_worktree(worktree, base_ref).await?;
    let commits = log_range(worktree, &format!("{base_ref}..HEAD")).await.map(|commits| json!(commits)).unwrap_or_else(|_| json!([]));
    Ok(read_payload(diff, numstat, commits, json!(base), json!(head)))
}

async fn mirror_payload(repo: &Path, base: &str, head: &str, base_json: Value, head_json: Value) -> Result<Value, String> {
    let diff = diff(repo, base, head).await?;
    let numstat = diff_numstat(repo, base, head).await?;
    let commits = log_range(repo, &format!("{base}..{head}")).await.map(|commits| json!(commits)).unwrap_or_else(|_| json!([]));
    Ok(read_payload(diff, numstat, commits, base_json, head_json))
}

/// `comparisonDiff`: a forge's comparison as a diff answer.
fn comparison_diff(label: &str, comparison: &Value, base: &str, head: &str) -> Value {
    let files = comparison["files"].as_array().cloned().unwrap_or_default();
    let sum = |key: &str| files.iter().map(|file| file[key].as_i64().unwrap_or(0)).sum::<i64>();
    let numstat: Vec<Value> = files.iter().map(|file| json!({ "path": file["path"], "additions": file["additions"], "deletions": file["deletions"] })).collect();
    let mut diff = json!({
        "patch": comparison["patch"], "files": files.len(), "additions": sum("additions"), "deletions": sum("deletions"), "numstat": numstat,
        "commits": comparison["commits"], "base": base, "head": head, "compareUrl": comparison["url"],
    });
    if autopilot_contracts::js::truthy(comparison.get("truncated")) {
        diff["truncated"] = json!(true);
        let url = autopilot_contracts::js::to_string(comparison.get("url")).unwrap_or_else(|| "undefined".into());
        diff["note"] = json!(format!("{label} returned only part of this change ({} files). See all of it at {url}", files.len()));
    }
    diff
}

fn provider(host: &PluginHost, ws: &PgRow, repo: &PgRow) -> Provider {
    let explicit = truthy(ws, "pr_provider").or_else(|| truthy(repo, "provider"));
    host.provider_for_remote(truthy(repo, "remote_url").as_deref(), explicit.as_deref())
}

/// `readChangeRequestDiff`: a linked change request's own diff, which still
/// answers after a merge, when the forge may have deleted the branch; the
/// forge's label with it, or why it cannot be read.
async fn read_change_request_diff(host: &PluginHost, ws: &PgRow, repo: &PgRow) -> Result<(Value, String), String> {
    let remote = truthy(repo, "remote_url");
    let pr_number = ws.try_get::<Option<i32>, _>("pr_number").ok().flatten().map(f64::from);
    let number = autopilot_contracts::change_request::change_request_number(pr_number, truthy(ws, "pr_url").as_deref()).or_else(|| {
        crate::domain::views::parse_stored_change(ws.try_get::<Option<Value>, _>("pr_status").ok().flatten()).and_then(|change| change.get("number").and_then(Value::as_i64))
    });
    let (Some(remote), Some(number)) = (remote, number) else { return Err("This workstream has no linked change request.".into()) };
    let provider = provider(host, ws, repo);
    let label = provider.label().to_string();
    let Provider::Forge(forge) = &provider else { return Err(format!("{label} cannot read a change request's diff.")) };
    let noun = forge.change_noun.clone().unwrap_or_else(|| "change request".into());
    match host.forge_call(&forge.id, "changeRequestDiff", json!([remote, number])).await {
        Ok(mut comparison) => {
            if let Some(url) = truthy(ws, "pr_url") {
                comparison["url"] = json!(url);
            }
            Ok((comparison, label))
        }
        Err(error) if error.message == "It has no changeRequestDiff" => Err(format!("{label} cannot read a {noun}'s diff.")),
        Err(error) => Err(format!("{label} could not read {noun} #{number}: {}", error.message)),
    }
}

/// What a change request changed, read from its forge: the request's own
/// diff when it has a number (so it answers after the branch is gone, as a
/// merged one's is) and the forge can read one, else the head branch compared
/// with the base. Nodes that look at a change (review, technical debt) and the
/// lifecycle's changed paths read it here.
pub async fn forge_change_diff(host: &PluginHost, provider: &Provider, remote_url: &str, number: Option<i64>, base: &str, head: &str) -> Result<Value, String> {
    let Provider::Forge(forge) = provider else { return Err("the local mirror has no forge to compare branches on".into()) };
    let compared = match number {
        Some(number) => match host.forge_call(&forge.id, "changeRequestDiff", json!([remote_url, number])).await {
            Err(error) if error.message == "It has no changeRequestDiff" => host.forge_call(&forge.id, "compare", json!([remote_url, base, head])).await,
            other => other,
        },
        None => host.forge_call(&forge.id, "compare", json!([remote_url, base, head])).await,
    };
    compared.map_err(|error| error.message)
}

/// `readChangeDiff`: [`forge_change_diff`] on the forge the remote belongs to; the base defaults to `main`.
pub async fn read_change_diff(host: &PluginHost, remote_url: &str, number: Option<i64>, base: Option<&str>, head: Option<&str>) -> Result<Value, String> {
    let provider = host.provider_for_remote(Some(remote_url), None);
    let base = base.map(str::trim).filter(|base| !base.is_empty()).unwrap_or("main");
    forge_change_diff(host, &provider, remote_url, number, base, head.map(str::trim).unwrap_or_default()).await
}

/// `forgeDiff`: a forge workspace's changes, from the forge's comparison. An
/// empty comparison (the branch was merged) or a failed one (the forge
/// deleted the branch) falls back to the linked change request's own diff.
async fn forge_diff(host: &PluginHost, ws: &PgRow, repo: &PgRow, base: &str, head: &str) -> Value {
    let Some(remote) = truthy(repo, "remote_url") else { return unavailable_diff("This repository has no remote to compare on.", base, head) };
    if head.is_empty() {
        return match read_change_request_diff(host, ws, repo).await {
            Ok((comparison, label)) => comparison_diff(&label, &comparison, base, head),
            Err(error) => unavailable_diff(&error, base, head),
        };
    }
    let provider = provider(host, ws, repo);
    let label = provider.label().to_string();
    let compared = match &provider {
        Provider::Forge(forge) => host.forge_call(&forge.id, "compare", json!([remote, base, head])).await.map_err(|error| error.message),
        Provider::Local => Err("the local mirror has no forge to compare branches on".to_string()),
    };
    match compared {
        Ok(comparison) => {
            if comparison["files"].as_array().is_none_or(Vec::is_empty) {
                if let Ok((change, label)) = read_change_request_diff(host, ws, repo).await {
                    return comparison_diff(&label, &change, base, head);
                }
            }
            comparison_diff(&label, &comparison, base, head)
        }
        Err(message) => match read_change_request_diff(host, ws, repo).await {
            Ok((change, label)) => comparison_diff(&label, &change, base, head),
            Err(error) => unavailable_diff(&format!("Could not read the changes from {label}: {message}. {error}"), base, head),
        },
    }
}

/// A linked change request's diff where the mirror cannot answer, or
/// `unavailable` with `note` and why the change request cannot either.
async fn change_request_or(host: &PluginHost, ws: &PgRow, repo: &PgRow, note: &str, base: &str, head: &str) -> Result<DiffAnswer, sqlx::Error> {
    match read_change_request_diff(host, ws, repo).await {
        Ok((comparison, label)) => answer(settle(comparison_diff(&label, &comparison, base, head))),
        Err(error) => answer(unavailable_diff(&format!("{note} {error}"), base, head)),
    }
}

/// The workstream's changes, from the fork point its branch recorded once merged.
pub async fn workstream_diff(db: &PgPool, data_dir: &Path, hub: &WorkerHub, host: &PluginHost, id: &str) -> Result<DiffAnswer, sqlx::Error> {
    let Some(ws) = row(db, "workstreams", id).await? else {
        return Ok(DiffAnswer::Json(StatusCode::NOT_FOUND, json!({ "error": "unknown workstream" })));
    };
    let no_repository = || answer(unavailable_diff("No repository linked to this workstream.", "", ""));
    let Some(repo_id) = truthy(&ws, "repo_id") else { return no_repository() };
    let Some(repo) = row(db, "repos", &repo_id).await? else { return no_repository() };

    let base = truthy(&ws, "base_branch").or_else(|| truthy(&repo, "default_branch")).unwrap_or_else(|| "main".into());
    let head = truthy(&ws, "branch").unwrap_or_default();
    if text(&ws, "workspace_mode").as_deref() == Some("forge") {
        return answer(settle(forge_diff(host, &ws, &repo, &base, &head).await));
    }
    if ws.try_get::<Option<bool>, _>("repo_ready").ok().flatten() == Some(false) {
        return answer(unavailable_diff("The repository is not prepared for this workstream yet.", &base, &head));
    }
    if head.is_empty() {
        return answer(unavailable_diff("This workstream has no branch.", &base, ""));
    }

    if let Some(external) = truthy(&ws, "external_path").map(PathBuf::from).filter(|path| has_checkout(path)) {
        let base_ref = if has_ref(&external, &base).await { base.as_str() } else { "HEAD" };
        if let Ok(mut payload) = worktree_payload(&external, base_ref, &base, &head).await {
            if base_ref == "HEAD" {
                payload["note"] = json!(format!("{base} is not available locally; showing uncommitted changes."));
            }
            return answer(settle(payload));
        }
    }

    let remote = truthy(&repo, "remote_url");
    let local_source = truthy(&repo, "source_path").filter(|path| Path::new(path).exists());
    let source = local_source.clone().or_else(|| remote.clone());
    let mirrors = Mirrors { db, data_dir, hub: Some(hub), network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
    let mirror = match mirrors.prepare_mirror(&repo_id, local_source.as_deref(), remote.as_deref()).await {
        Ok(mirror) => mirror,
        Err(err) => {
            return answer(unavailable_diff(&format!("Could not prepare the repository mirror: {}", err.message()), &base, &head));
        }
    };

    let branch_ref = format!("refs/heads/{head}");
    if let Some(local_source) = &local_source {
        let _ = mirrors.fetch_branch(&mirror, local_source, &head).await;
    } else if let Some(source) = &source {
        if !has_ref(&mirror, &branch_ref).await {
            let _ = mirrors.fetch_branch(&mirror, source, &head).await;
        }
    }
    if !has_ref(&mirror, &branch_ref).await {
        return change_request_or(host, &ws, &repo, &format!("The branch {head} is not available locally yet."), &base, &head).await;
    }

    let mut base_ref = format!("refs/heads/{base}");
    if !has_ref(&mirror, &base_ref).await {
        let tracking = format!("refs/remotes/origin/{base}");
        if has_ref(&mirror, &tracking).await {
            base_ref = tracking;
        } else if let Some(remote) = &remote {
            if let Ok((_, fetched)) = mirrors.fetch_base(&mirror, remote, &base).await {
                base_ref = fetched;
            }
        }
    }
    if !has_ref(&mirror, &base_ref).await {
        return answer(unavailable_diff(&format!("The base branch {base} is not available locally yet."), &base, &head));
    }

    // The handler did not catch this; Fastify answered the throw.
    let branch_head = match rev_parse(&mirror, &branch_ref).await {
        Ok(head) => head,
        Err(err) => {
            let message = crate::http::fastify_error(StatusCode::INTERNAL_SERVER_ERROR, None, &err.to_string());
            return Ok(DiffAnswer::Json(StatusCode::INTERNAL_SERVER_ERROR, message));
        }
    };
    let base_head = rev_parse(&mirror, &base_ref).await.ok();
    let merged = match &base_head {
        Some(base_head) => is_ancestor(&mirror, &branch_head, base_head).await,
        None => false,
    };
    let fork = match truthy(&ws, "branch_base_sha") {
        Some(recorded) if merged && is_ancestor(&mirror, &recorded, &branch_head).await => Some(recorded),
        _ => None,
    };
    if merged && fork.is_none() {
        if text(&ws, "status").as_deref() != Some("done") {
            return answer(empty_diff("No changes on this branch.", &base, &head));
        }
        let note = "This workstream is merged; its pre-merge base was not recorded, so its changes cannot be reconstructed.";
        return change_request_or(host, &ws, &repo, note, &base, &head).await;
    }
    let compare_base = match fork {
        Some(fork) => fork,
        None => merge_base(&mirror, &base_ref, &branch_head).await.unwrap_or(base_ref),
    };

    let home = home_path(data_dir, id);
    let at_home = if home.join(".git").exists() { rev_parse(&home, "HEAD").await.ok() } else { None };
    if at_home.as_deref() == Some(branch_head.as_str()) {
        if let Ok(payload) = worktree_payload(&home, &compare_base, &base, &head).await {
            return answer(settle(payload));
        }
    }

    match mirror_payload(&mirror, &compare_base, &branch_head, json!(base), json!(head)).await {
        Ok(payload) => answer(settle(payload)),
        Err(message) => Ok(DiffAnswer::Json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": message }))),
    }
}

/// One run's changes: its base commit to its branch, in the mirror.
pub async fn run_diff(db: &PgPool, host: &PluginHost, id: &str) -> Result<DiffAnswer, sqlx::Error> {
    let Some(run) = row(db, "runs", id).await? else {
        return Ok(DiffAnswer::Json(StatusCode::NOT_FOUND, json!({ "error": "unknown run" })));
    };
    let ws = match text(&run, "workstream_id") {
        Some(workstream_id) => row(db, "workstreams", &workstream_id).await?,
        None => None,
    };
    let no_repository = || answer(empty_diff("no repository", "", ""));
    let Some(ws) = ws else { return no_repository() };
    let Some(repo_id) = truthy(&ws, "repo_id") else { return no_repository() };
    let Some(repo) = row(db, "repos", &repo_id).await? else { return no_repository() };

    let base = text(&run, "base_sha").or_else(|| text(&ws, "base_branch"));
    let head = text(&run, "branch").or_else(|| text(&ws, "branch"));
    let js = |value: &Option<String>| value.clone().unwrap_or_else(|| "null".into());
    if text(&ws, "workspace_mode").as_deref() == Some("forge") {
        return answer(settle(forge_diff(host, &ws, &repo, &js(&base), &js(&head)).await));
    }
    let (base_text, head_text) = (js(&base), js(&head));
    let mirror = text(&repo, "mirror_path").map(PathBuf::from);
    let has_head = match &mirror {
        Some(mirror) => has_ref(mirror, &format!("refs/heads/{head_text}")).await,
        None => false,
    };
    let Some(mirror) = mirror.filter(|_| has_head) else {
        return answer(json!({ "patch": "", "files": 0, "additions": 0, "deletions": 0, "commits": [], "base": base, "head": head }));
    };
    match mirror_payload(&mirror, &base_text, &head_text, json!(base), json!(head)).await {
        Ok(payload) => answer(payload),
        Err(message) => Ok(DiffAnswer::Json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": message }))),
    }
}
