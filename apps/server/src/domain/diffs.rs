//! `GET /api/workstreams/:id/diff` and `GET /api/runs/:id/diff`, ported from
//! `apps/api/src/routes.ts`, including the mirror writes a read makes first
//! (`repo_manager::Mirrors`).
//!
//! The TypeScript handlers stay for what needs the forge plugin, and such a
//! request is forwarded: a `forge` workstream (the forge's comparison), a
//! linked change request's own diff, and a fetch or clone from a forge's
//! remote while the TypeScript API is not linked to lend its credential. A
//! mirror write made before the forward is one the TypeScript handler would
//! repeat as a no-op.

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::domain::repo_manager::{
    diff, diff_numstat, diff_numstat_worktree, diff_worktree, has_ref, home_path, is_ancestor, log_range, merge_base, rev_parse,
    DiffResult, Mirrors, NumstatEntry, WriteError, GIT_NETWORK_TIMEOUT_MS,
};
use crate::domain::worker_hub::WorkerHub;

pub enum DiffAnswer {
    Json(StatusCode, Value),
    /// Only the TypeScript handler can answer: it needs the forge plugin or writes the mirror.
    Forward,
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

/// Whether `readChangeRequestDiff` would ask the forge plugin: a remote and a linked change request.
fn reads_change_request(ws: &PgRow, remote: &Option<String>) -> bool {
    remote.is_some()
        && (ws.try_get::<Option<i32>, _>("pr_number").ok().flatten().is_some()
            || truthy(ws, "pr_url").is_some()
            || ws.try_get::<Option<Value>, _>("pr_status").ok().flatten().is_some_and(|status| !status.is_null()))
}

/// A best-effort write, as the TypeScript handler's `.catch(() => undefined)`, unless only it can make it.
macro_rules! unless_unlinked {
    ($write:expr) => {
        match $write {
            Err(WriteError::Unlinked) => return Ok(DiffAnswer::Forward),
            other => other,
        }
    };
}

/// The workstream's changes, from the fork point its branch recorded once merged.
pub async fn workstream_diff(db: &PgPool, data_dir: &Path, hub: Option<&WorkerHub>, id: &str) -> Result<DiffAnswer, sqlx::Error> {
    let Some(ws) = row(db, "workstreams", id).await? else {
        return Ok(DiffAnswer::Json(StatusCode::NOT_FOUND, json!({ "error": "unknown workstream" })));
    };
    let no_repository = || answer(unavailable_diff("No repository linked to this workstream.", "", ""));
    let Some(repo_id) = truthy(&ws, "repo_id") else { return no_repository() };
    let Some(repo) = row(db, "repos", &repo_id).await? else { return no_repository() };

    let base = truthy(&ws, "base_branch").or_else(|| truthy(&repo, "default_branch")).unwrap_or_else(|| "main".into());
    let head = truthy(&ws, "branch").unwrap_or_default();
    if text(&ws, "workspace_mode").as_deref() == Some("forge") {
        return Ok(DiffAnswer::Forward);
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
    let mirrors = Mirrors { db, data_dir, hub, network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
    let mirror = match mirrors.prepare_mirror(&repo_id, local_source.as_deref(), remote.as_deref()).await {
        Ok(mirror) => mirror,
        Err(WriteError::Unlinked) => return Ok(DiffAnswer::Forward),
        Err(WriteError::Failed(message)) => {
            return answer(unavailable_diff(&format!("Could not prepare the repository mirror: {message}"), &base, &head));
        }
    };

    let no_change_request = "This workstream has no linked change request.";
    let branch_ref = format!("refs/heads/{head}");
    if let Some(local_source) = &local_source {
        let _ = unless_unlinked!(mirrors.fetch_branch(&mirror, local_source, &head).await);
    } else if let Some(source) = &source {
        if !has_ref(&mirror, &branch_ref).await {
            let _ = unless_unlinked!(mirrors.fetch_branch(&mirror, source, &head).await);
        }
    }
    if !has_ref(&mirror, &branch_ref).await {
        if reads_change_request(&ws, &remote) {
            return Ok(DiffAnswer::Forward);
        }
        return answer(unavailable_diff(&format!("The branch {head} is not available locally yet. {no_change_request}"), &base, &head));
    }

    let mut base_ref = format!("refs/heads/{base}");
    if !has_ref(&mirror, &base_ref).await {
        let tracking = format!("refs/remotes/origin/{base}");
        if has_ref(&mirror, &tracking).await {
            base_ref = tracking;
        } else if let Some(remote) = &remote {
            if let Ok((_, fetched)) = unless_unlinked!(mirrors.fetch_base(&mirror, remote, &base).await) {
                base_ref = fetched;
            }
        }
    }
    if !has_ref(&mirror, &base_ref).await {
        return answer(unavailable_diff(&format!("The base branch {base} is not available locally yet."), &base, &head));
    }

    let Ok(branch_head) = rev_parse(&mirror, &branch_ref).await else { return Ok(DiffAnswer::Forward) };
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
        if reads_change_request(&ws, &remote) {
            return Ok(DiffAnswer::Forward);
        }
        return answer(unavailable_diff(
            &format!(
                "This workstream is merged; its pre-merge base was not recorded, so its changes cannot be reconstructed. {no_change_request}"
            ),
            &base,
            &head,
        ));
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
pub async fn run_diff(db: &PgPool, id: &str) -> Result<DiffAnswer, sqlx::Error> {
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
    if text(&ws, "workspace_mode").as_deref() == Some("forge") {
        return Ok(DiffAnswer::Forward);
    }
    let js = |value: &Option<String>| value.clone().unwrap_or_else(|| "null".into());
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
