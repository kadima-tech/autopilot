//! Preparing a `mirror` workstream's repository before its first run is
//! leased, with the Rust run lifecycle. Port of `CommandService.prepareWorkstream`,
//! `preparePending`, `prepareWorkstreamRepository` and `cloneAdvice`
//! (`apps/api/src/domain/commands.ts`): the mirror, a fresh base and the
//! branch ref; the checkout itself is added when a run is leased.
//!
//! A clone can take minutes, so it runs in the background, once per
//! workstream at a time. Success records the branch's fork point and wakes
//! dispatch; a failure fails the queued runs, which is where the user sees it,
//! and lets the next claim choose the workspace mode again.

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};

use crate::domain::repo_manager::{base_ref_for, has_ref, rev_parse, Mirrors, GIT_NETWORK_TIMEOUT_MS};
use crate::domain::run_completion::forge_refused;
use crate::domain::worker_hub::{RunContext, WorkerHub};
use crate::domain::workstream_grant::fail_unleased_run;
use crate::domain::workstream_lifecycle::{append, detect};

/// Start preparing `workstream_id`'s repository, unless it is already being prepared.
pub fn prepare(hub: Arc<WorkerHub>, workstream_id: String) {
    if !hub.start_preparing(&workstream_id) {
        return;
    }
    tokio::spawn(async move {
        if let Err(err) = prepared(&hub, &workstream_id).await {
            eprintln!("[server] repository preparation of {workstream_id} did not settle: {err:#}");
        }
        hub.done_preparing(&workstream_id);
    });
}

/// `preparePending`: after a restart, the `mirror` workstreams a queued run is
/// waiting on. One no runtime has claimed yet is left alone, so nothing is
/// cloned for a workstream that turns out to live on its forge.
pub async fn prepare_pending(hub: &Arc<WorkerHub>, db: &PgPool) -> sqlx::Result<()> {
    let waiting: Vec<String> = sqlx::query_scalar(
        "select w.id from workstreams w
          where not w.repo_ready and w.workspace_mode = 'mirror'
            and exists (select 1 from runs r where r.workstream_id = w.id and r.status = 'queued')",
    )
    .fetch_all(db)
    .await?;
    for workstream_id in waiting {
        prepare(hub.clone(), workstream_id);
    }
    Ok(())
}

async fn prepared(hub: &WorkerHub, workstream_id: &str) -> anyhow::Result<()> {
    let Some(context) = hub.run_context() else { anyhow::bail!("this server does not run the workstream lifecycle") };
    let db = hub.pool();
    match prepare_repository(hub, context, workstream_id).await {
        Ok(branch_base_sha) => {
            append(db, workstream_id, &[("workstream.workspace.prepared", json!({ "branchBaseSha": branch_base_sha }))], "system").await?;
            hub.wake();
        }
        Err(error) => {
            let queued = sqlx::query("select id, workstream_id from runs where workstream_id = $1 and status = 'queued'")
                .bind(workstream_id)
                .fetch_all(db)
                .await?;
            for run in &queued {
                let row = json!({ "id": run.get::<String, _>("id"), "workstream_id": run.get::<String, _>("workstream_id") });
                fail_unleased_run(db, row.as_object().expect("an object"), &error, &error, None).await?;
            }
            append(db, workstream_id, &[("workstream.workspace.failed", json!({ "error": error }))], "system").await?;
            if queued.is_empty() {
                eprintln!("[server] could not prepare the repository of {workstream_id}: {error}");
            }
        }
    }
    Ok(())
}

fn text(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

/// `prepareWorkstreamRepository`: the mirror and the branch; a new branch's fork point.
async fn prepare_repository(hub: &WorkerHub, context: &RunContext, workstream_id: &str) -> Result<Option<String>, String> {
    let db = hub.pool();
    let failed = |err: sqlx::Error| err.to_string();
    let Some(ws) = sqlx::query("select repo_id, branch, base_branch from workstreams where id = $1").bind(workstream_id).fetch_optional(db).await.map_err(failed)?
    else {
        return Ok(None);
    };
    let Some(repo_id) = text(&ws, "repo_id") else { return Ok(None) };
    let Some(repo) = sqlx::query("select id, name, source_path, remote_url from repos where id = $1").bind(&repo_id).fetch_optional(db).await.map_err(failed)?
    else {
        return Ok(None);
    };
    let mirrors = Mirrors { db, data_dir: &context.data_dir, hub: Some(hub), network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
    let name = text(&repo, "name").unwrap_or_default();
    let remote_url = text(&repo, "remote_url");
    // Imported Conductor projects point at the checkout that already has the
    // objects, so the first task does not re-download the repository.
    let source_path = text(&repo, "source_path").filter(|path| !path.is_empty() && Path::new(path).exists());
    let mirror = match mirrors.prepare_mirror(&repo_id, source_path.as_deref(), remote_url.as_deref()).await {
        Ok(mirror) => mirror,
        Err(err) => {
            let detail = err.message();
            let advice = clone_advice(context, &detail, remote_url.as_deref()).await;
            let advice = if advice.is_empty() { String::new() } else { format!(" {advice}") };
            return Err(format!("Could not prepare repository \"{name}\": {detail}.{advice}"));
        }
    };
    // "Start from the latest main" has to be enforced here, not only promised
    // in the prompt: the mirror's own branch can be arbitrarily old.
    let base_branch = text(&ws, "base_branch").unwrap_or_else(|| "main".into());
    let branch = text(&ws, "branch").unwrap_or_default();
    let remote = remote_url.as_deref().map(autopilot_contracts::schema::js_trim).filter(|url| !url.is_empty());
    let mut base_ref = base_ref_for(remote, &base_branch);
    if let Some(remote) = remote {
        match mirrors.fetch_base(&mirror, remote, &base_branch).await {
            Ok((_, fetched)) => base_ref = fetched,
            Err(err) => {
                let message = err.message();
                let lines: Vec<&str> = message.split('\n').collect();
                let detail = lines[lines.len().saturating_sub(3)..].join(" ");
                return Err(format!(
                    "Could not fetch the latest {base_branch} from the remote for {name}: {detail}. Check the remote and base branch and retry."
                ));
            }
        }
    }
    // A branch that already exists keeps the base it was created from; only a
    // new branch records its fork point, which the Changes panel diffs from.
    let existed = has_ref(&mirror, &format!("refs/heads/{branch}")).await;
    mirrors.create_branch(&mirror, &branch, &base_ref).await.map_err(|err| err.message())?;
    Ok(if existed { None } else { rev_parse(&mirror, &base_ref).await.ok() })
}

/// `cloneAdvice`: what to change when the control plane could not clone a
/// repository; empty when the failure is local and git's own words are all there is.
async fn clone_advice(context: &RunContext, error: &str, remote_url: Option<&str>) -> String {
    let Some(remote_url) = remote_url.filter(|url| !url.is_empty()) else {
        return "Give the repository a remote URL the control plane can reach and retry.".into();
    };
    // `GitTimeoutError`, as `git_with` words a stopped clone or fetch.
    if error.contains(" did not finish within ") && error.contains(" and was stopped;") {
        return "Retry the run once the remote is reachable.".into();
    }
    if !forge_refused(error) {
        return String::new();
    }
    let provider = context.plugin_host.provider_for_remote(Some(remote_url), None);
    let status = detect(&context.plugin_host, &provider).await.unwrap_or(Value::Null);
    let account = status.get("account").and_then(Value::as_str).filter(|account| !account.is_empty());
    match account {
        None => {
            let sign_in = if provider.id() == "local" { "sign-in".to_string() } else { format!("{} sign-in", provider.label()) };
            format!("The control plane has no {sign_in} that can read {remote_url}. Connect an account in Settings.")
        }
        Some(account) => format!(
            "The control plane cloned {remote_url} as {} account {account}. Check that account can read the repository; an organisation may also need to approve Autopilot's sign-in.",
            provider.label()
        ),
    }
}
