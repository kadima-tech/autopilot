//! "Prepare a checkout of this workstream on this runtime": where a Verify
//! step or a grounding capture runs, and what that runtime needs to have the
//! workstream's checkout there. Port of
//! `apps/api/src/domain/checkout-provisioning.ts`: the checkout leases
//! (`checkout_leases`, whose tokens `/api/git` authorizes), the local
//! provisioner, reading a workstream's checkout request, and the Verify
//! activity (`verify_activity`, which `…/verify-status` answers from).
//!
//! The TypeScript copy stays for `workstream.verify` and grounding while the
//! TypeScript hub or plugin host runs them (either switch at `typescript`).

use std::path::Path;

use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::sync::{mpsc, oneshot};

use crate::db::iso;
use crate::domain::forge_workspace::{fixed_workspace_mode, unpushed_work_of, UnpushedWork};
use crate::domain::git_http::{same_token, GitGrant};
use crate::domain::ids::random_uuid;
use crate::domain::repo_manager::{base_ref_for, has_ref, home_path, mirror_path, rev_parse};
use crate::domain::worker_hub::VerifyRuntime;
use crate::plugin_host::PluginHost;

/// The setting that names the provisioner.
pub const CHECKOUT_PROVISIONER_SETTING: &str = "AUTOPILOT_CHECKOUT_PROVISIONER";

/// What is known about a workstream's checkout, read once for a Verify step.
pub struct CheckoutRequest {
    pub workstream_id: String,
    pub branch: String,
    pub base_branch: String,
    /// Where the branch lives; `None` before a run claimed the workstream.
    pub mode: Option<&'static str>,
    pub repo: Option<(String, Option<String>)>,
    /// The forge head the last run pushed, or the mirror's branch.
    pub recorded_head: Option<String>,
    pub mirror_base_ref: Option<String>,
    pub last_runtime_id: Option<String>,
    pub unpushed: Option<UnpushedWork>,
    /// Runtime names, including offline ones, for what the reviewer reads.
    pub names: Vec<(String, String)>,
    /// This server's own checkout, which a `shared` runtime sees.
    pub shared_path: String,
}

/// Where a step runs, or why not (`CheckoutPlan`).
pub enum CheckoutPlan {
    Ready(Planned),
    Refused { state: &'static str, detail: String },
}

pub struct Planned {
    pub runtime_id: String,
    pub runtime_name: String,
    /// The checkout's path on a runtime that shares this server's disk.
    pub workspace: Option<String>,
    /// Present when the runtime must prepare the checkout first.
    pub checkout: Option<Value>,
    /// The checkout lease to end once the step has an answer.
    pub lease_id: Option<String>,
}

/// `checkoutProvisioner`: the provisioner the setting names, or why there is none. Only `local` is installed.
pub fn provisioner_refusal() -> Option<String> {
    let kind = std::env::var(CHECKOUT_PROVISIONER_SETTING).ok().map(|kind| kind.trim().to_string()).filter(|kind| !kind.is_empty()).unwrap_or_else(|| "local".into());
    (kind != "local").then(|| format!("{CHECKOUT_PROVISIONER_SETTING} names \"{kind}\", which no installed runtime kind provides (local)."))
}

/* ------------------------------------------------------------------ */
/* Checkout leases                                                     */
/* ------------------------------------------------------------------ */

/// `CheckoutLeases.open`: a lease to prepare one checkout, readable over `/api/git` until it ends or expires.
async fn open_lease(db: &PgPool, runtime_id: &str, workstream_id: &str, repo_id: &str, read_refs: &[String], ttl_ms: u64) -> sqlx::Result<(String, String)> {
    sqlx::query("delete from checkout_leases where expires_at <= now()").execute(db).await?;
    let id = format!("co_{}", random_uuid());
    let token = random_uuid();
    sqlx::query(
        "insert into checkout_leases (id, token, runtime_id, workstream_id, repo_id, read_refs, expires_at)
         values ($1, $2, $3, $4, $5, $6::jsonb, now() + make_interval(secs => $7::double precision / 1000))",
    )
    .bind(&id)
    .bind(&token)
    .bind(runtime_id)
    .bind(workstream_id)
    .bind(repo_id)
    .bind(json!(read_refs))
    .bind(ttl_ms as f64)
    .execute(db)
    .await?;
    Ok((id, token))
}

/// `CheckoutLeases.end`.
pub async fn end_lease(db: &PgPool, id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from checkout_leases where id = $1").bind(id).execute(db).await.map(drop)
}

/// `CheckoutLeases.endHeldBy`: a disconnected runtime's leases end with it.
pub async fn end_leases_held_by(db: &PgPool, runtime_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from checkout_leases where runtime_id = $1").bind(runtime_id).execute(db).await.map(drop)
}

/// At boot, when this server runs the Verify steps: none of the leases or activity a previous process left survived it.
pub async fn clear(db: &PgPool) -> sqlx::Result<()> {
    sqlx::query("delete from checkout_leases").execute(db).await?;
    sqlx::query("delete from verify_activity").execute(db).await.map(drop)
}

/// A ref no checkout lease can write: the grant refuses every push.
fn verify_push_ref(lease_id: &str) -> String {
    format!("refs/autopilot/verify/{lease_id}")
}

/// `CheckoutLeases.authorizeGit`: a read-only grant for a held, unexpired checkout lease's token.
pub async fn authorize_checkout_lease(db: &PgPool, token: &str, repo_id: &str) -> sqlx::Result<Option<GitGrant>> {
    let row = sqlx::query("select id, token, repo_id, read_refs, expires_at > now() as live from checkout_leases where token = $1")
        .bind(token)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(None) };
    let stored: String = row.try_get("token")?;
    let live: Option<bool> = row.try_get("live")?;
    if !same_token(&stored, token) || row.try_get::<String, _>("repo_id")? != repo_id || live != Some(true) {
        return Ok(None);
    }
    let id: String = row.try_get("id")?;
    let read_refs: Vec<String> = row
        .try_get::<Value, _>("read_refs")?
        .as_array()
        .map(|refs| refs.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    Ok(Some(GitGrant {
        branch_ref: read_refs.first().cloned().unwrap_or_default(),
        read_refs,
        push_ref: verify_push_ref(&id),
        run_id: id,
        read_only: true,
    }))
}

/* ------------------------------------------------------------------ */
/* What the reviewer reads                                             */
/* ------------------------------------------------------------------ */

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// `unpushedElsewhereDetail`.
fn unpushed_elsewhere_detail(holder: &str, sha: &str) -> String {
    format!(
        "{holder} holds commits of this work that never reached the remote ({}), and it is offline. Any other computer would run the branch without them, so nothing ran. Bring {holder} back online, or discard those commits on the work first.",
        short(sha)
    )
}

/// `unsupportedWorkerDetail`.
fn unsupported_worker_detail(runtime: &str, holder: Option<&str>) -> String {
    let where_ = match holder {
        Some(holder) => format!("{holder}, which ran this work, is offline"),
        None => "no online computer has this work's checkout".into(),
    };
    format!("{where_}, and {runtime} runs an older worker that cannot prepare a checkout. Update the worker on {runtime} and try again.")
}

/// `credentialUnavailableDetail`.
fn credential_unavailable_detail(runtime: &str, remote_url: &str) -> String {
    format!(
        "The control plane has no forge credential it can seal to {runtime} for {remote_url}, so the branch cannot be fetched there. Connect the forge with an account that can read the repository, check {runtime} is approved, then try again."
    )
}

/* ------------------------------------------------------------------ */
/* The local provisioner                                               */
/* ------------------------------------------------------------------ */

/// `LocalCheckoutProvisioner.plan`: the computer that already has the
/// checkout, else another online computer that prepares one from the branch
/// under a checkout lease.
pub async fn plan(db: &PgPool, host: &PluginHost, request: &CheckoutRequest, runtimes: &[VerifyRuntime], ttl_ms: u64) -> sqlx::Result<CheckoutPlan> {
    let name = |id: &str| -> String {
        runtimes
            .iter()
            .find(|runtime| runtime.runtime_id == id)
            .map(|runtime| runtime.name.clone())
            .or_else(|| request.names.iter().find(|(known, _)| known == id).map(|(_, name)| name.clone()))
            .unwrap_or_else(|| id.to_string())
    };
    let find = |id: Option<&str>| id.and_then(|id| runtimes.iter().find(|runtime| runtime.runtime_id == id));
    let existing = |runtime: &VerifyRuntime| {
        CheckoutPlan::Ready(Planned {
            runtime_id: runtime.runtime_id.clone(),
            runtime_name: runtime.name.clone(),
            workspace: (!runtime.git).then(|| request.shared_path.clone()),
            checkout: None,
            lease_id: None,
        })
    };
    let refused = |state: &'static str, detail: String| Ok(CheckoutPlan::Refused { state, detail });

    if let Some(unpushed) = &request.unpushed {
        if let Some(holder) = find(Some(&unpushed.runtime_id)) {
            return Ok(existing(holder));
        }
        return refused("stale", unpushed_elsewhere_detail(&name(&unpushed.runtime_id), &unpushed.sha));
    }
    // A forge branch is never in this server's checkout, so a shared runtime holds none of it.
    if let Some(last) = find(request.last_runtime_id.as_deref()) {
        if request.mode != Some("forge") || last.git {
            return Ok(existing(last));
        }
    }
    if request.mode != Some("forge") {
        if let Some(shared) = runtimes.iter().find(|runtime| !runtime.git) {
            return Ok(existing(shared));
        }
    }

    if runtimes.is_empty() {
        return refused("no_checkout", "No computer is online, so there is no checkout to run this in.".into());
    }
    let (Some((repo_id, remote_url)), Some(mode)) = (&request.repo, request.mode) else {
        return refused("no_checkout", "This work has no checkout yet: no run has prepared its branch.".into());
    };
    let Some(recorded_head) = &request.recorded_head else {
        return refused(
            "no_checkout",
            format!("{} has no recorded commit on the remote yet, so no other computer can prepare it. Run Verify on the computer that ran the work.", request.branch),
        );
    };
    let able: Vec<&VerifyRuntime> = runtimes.iter().filter(|runtime| runtime.git && (mode != "forge" || runtime.forge_workspace)).collect();
    if able.is_empty() {
        return refused("no_checkout", "None of the online computers keeps its own checkout, so none can prepare this work's branch.".into());
    }
    let Some(runtime) = able.iter().find(|candidate| candidate.checkout_on_demand) else {
        let holder = request.last_runtime_id.as_deref().map(name);
        return refused("unsupported", unsupported_worker_detail(&able[0].name, holder.as_deref()));
    };
    let branch_ref = format!("refs/heads/{}", request.branch);
    let read_refs: Vec<String> = std::iter::once(branch_ref).chain(request.mirror_base_ref.clone()).collect();
    let (lease_id, token) = open_lease(db, &runtime.runtime_id, &request.workstream_id, repo_id, &read_refs, ttl_ms).await?;
    let git = if mode == "forge" {
        let url = remote_url.as_deref().map(str::trim).unwrap_or_default().to_string();
        let access = if url.is_empty() { Value::Null } else { host.sealed_forge_access(&url, runtime.public_key.as_deref()).await };
        if access.is_null() {
            end_lease(db, &lease_id).await?;
            let what = if url.is_empty() { "this repository" } else { url.as_str() };
            return refused("credential_unavailable", credential_unavailable_detail(&runtime.name, what));
        }
        // No refresh URL: the credential cannot be renewed outside this lease.
        json!({
            "mode": "forge", "repoId": repo_id, "branch": request.branch, "baseBranch": request.base_branch,
            "expectedHead": recorded_head, "forge": { "url": url, "access": access },
        })
    } else {
        // Fetched from this server with a read-only token: no forge credential leaves it.
        json!({
            "url": format!("/api/git/{repo_id}.git"), "repoId": repo_id, "branch": request.branch, "headSha": recorded_head,
            "baseRef": request.mirror_base_ref, "pushRef": verify_push_ref(&lease_id), "token": token,
        })
    };
    Ok(CheckoutPlan::Ready(Planned {
        runtime_id: runtime.runtime_id.clone(),
        runtime_name: runtime.name.clone(),
        workspace: None,
        checkout: Some(json!({ "leaseId": lease_id, "ttlMs": ttl_ms, "baseBranch": request.base_branch, "expectedHead": recorded_head, "git": git })),
        lease_id: Some(lease_id),
    }))
}

/* ------------------------------------------------------------------ */
/* Reading the request                                                 */
/* ------------------------------------------------------------------ */

/// `loadCheckoutRequest`: what a Verify step needs to know about a workstream's checkout; `None` for an unknown workstream.
pub async fn load_checkout_request(db: &PgPool, data_dir: &Path, workstream_id: &str) -> sqlx::Result<Option<CheckoutRequest>> {
    let row = sqlx::query(
        "select w.id, w.branch, w.base_branch, w.workspace_mode, w.repo_ready, w.head_sha, w.repo_id,
                w.unpushed_runtime_id, w.unpushed_sha, w.unpushed_refused, r.remote_url,
                (select runtime_id from runs where workstream_id = w.id and runtime_id is not null
                  order by created_at desc limit 1) as last_runtime_id
           from workstreams w left join repos r on r.id = w.repo_id where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    let repo_id = text("repo_id").filter(|id| !id.is_empty());
    let mode = repo_id.as_ref().and_then(|_| fixed_workspace_mode(text("workspace_mode").as_deref(), row.try_get::<Option<bool>, _>("repo_ready").ok().flatten()));
    let branch = text("branch").unwrap_or_default();
    let base_branch = text("base_branch").unwrap_or_else(|| "main".into());
    let remote_url = text("remote_url");
    let mut recorded_head = None;
    let mut mirror_base_ref = None;
    if mode == Some("forge") {
        recorded_head = text("head_sha").filter(|sha| !sha.is_empty());
    }
    if let (Some("mirror"), Some(repo_id)) = (mode, &repo_id) {
        let mirror = mirror_path(data_dir, repo_id);
        recorded_head = rev_parse(&mirror, &format!("refs/heads/{branch}")).await.ok();
        for candidate in [base_ref_for(remote_url.as_deref(), &base_branch), format!("refs/heads/{base_branch}")] {
            if has_ref(&mirror, &candidate).await {
                mirror_base_ref = Some(candidate);
                break;
            }
        }
    }
    let unpushed = unpushed_work_of(text("unpushed_runtime_id").as_deref(), text("unpushed_sha").as_deref(), text("unpushed_refused").as_deref());
    let last_runtime_id = text("last_runtime_id").filter(|id| !id.is_empty());
    let ids: Vec<String> = last_runtime_id.iter().cloned().chain(unpushed.as_ref().map(|work| work.runtime_id.clone())).collect();
    let names: Vec<(String, String)> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as::<_, (String, Option<String>)>("select id, name from runtimes where id = any($1)")
            .bind(&ids)
            .fetch_all(db)
            .await?
            .into_iter()
            .map(|(id, name)| (id.clone(), name.unwrap_or(id)))
            .collect()
    };
    Ok(Some(CheckoutRequest {
        workstream_id: workstream_id.to_string(),
        branch,
        base_branch,
        mode,
        repo: repo_id.map(|id| (id, remote_url)),
        recorded_head,
        mirror_base_ref,
        last_runtime_id,
        unpushed,
        names,
        shared_path: home_path(data_dir, workstream_id).display().to_string(),
    }))
}

/* ------------------------------------------------------------------ */
/* What is running now                                                 */
/* ------------------------------------------------------------------ */

/// `VerifyActivity.view`: the step in progress for a workstream, or idle.
pub async fn verify_activity_view(db: &PgPool, workstream_id: &str) -> sqlx::Result<Value> {
    let row = sqlx::query("select state, action, runtime_name, detail, since from verify_activity where workstream_id = $1")
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(json!({ "state": "idle" })) };
    let mut view = json!({ "state": row.try_get::<String, _>("state")? });
    for (key, column) in [("action", "action"), ("runtimeName", "runtime_name"), ("detail", "detail")] {
        if let Some(value) = row.try_get::<Option<String>, _>(column)? {
            view[key] = json!(value);
        }
    }
    view["since"] = json!(iso(row.try_get("since")?));
    Ok(view)
}

/// `VerifyActivity.begin`: false when a step already runs for this workstream.
pub async fn begin_activity(db: &PgPool, workstream_id: &str, action: &str) -> sqlx::Result<bool> {
    let begun: Option<String> = sqlx::query_scalar(
        "insert into verify_activity (workstream_id, state, action) values ($1, 'running', $2)
         on conflict (workstream_id) do nothing returning workstream_id",
    )
    .bind(workstream_id)
    .bind(action)
    .fetch_optional(db)
    .await?;
    Ok(begun.is_some())
}

/// A change to a step's activity row; `None` keeps a column.
#[derive(Default)]
pub struct ActivityPatch {
    pub state: Option<&'static str>,
    pub runtime_name: Option<String>,
    pub detail: Option<String>,
}

/// One step's activity writes, applied in the order they were made, as the
/// TypeScript `VerifyActivity` queued each workstream's writes: progress
/// arrives as callbacks, and a later line must never be overwritten by an
/// earlier one.
#[derive(Clone)]
pub struct ActivityWriter {
    writes: mpsc::UnboundedSender<(Option<ActivityPatch>, Option<oneshot::Sender<()>>)>,
}

impl ActivityWriter {
    pub fn start(db: PgPool, workstream_id: String) -> ActivityWriter {
        let (writes, mut queue) = mpsc::unbounded_channel::<(Option<ActivityPatch>, Option<oneshot::Sender<()>>)>();
        tokio::spawn(async move {
            while let Some((patch, done)) = queue.recv().await {
                let written = match &patch {
                    Some(patch) => sqlx::query(
                        "update verify_activity set state = coalesce($2, state), runtime_name = coalesce($3, runtime_name), detail = coalesce($4, detail)
                          where workstream_id = $1",
                    )
                    .bind(&workstream_id)
                    .bind(patch.state)
                    .bind(&patch.runtime_name)
                    .bind(&patch.detail)
                    .execute(&db)
                    .await
                    .map(drop),
                    None => sqlx::query("delete from verify_activity where workstream_id = $1").bind(&workstream_id).execute(&db).await.map(drop),
                };
                if let Err(err) = written {
                    eprintln!("[server] could not record the Verify activity of {workstream_id}: {err}");
                }
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
        });
        ActivityWriter { writes }
    }

    /// Queue a change without waiting for it.
    pub fn update(&self, patch: ActivityPatch) {
        let _ = self.writes.send((Some(patch), None));
    }

    /// Queue a change and wait until it is written.
    pub async fn write(&self, patch: ActivityPatch) {
        let (done, written) = oneshot::channel();
        if self.writes.send((Some(patch), Some(done))).is_ok() {
            let _ = written.await;
        }
    }

    /// `VerifyActivity.end`, after every change queued before it.
    pub async fn end(self) {
        let (done, written) = oneshot::channel();
        if self.writes.send((None, Some(done))).is_ok() {
            let _ = written.await;
        }
    }
}
