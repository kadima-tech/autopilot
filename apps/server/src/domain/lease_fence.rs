//! The workstream lease table, as the worker hub keeps it: the fence and
//! renewal of every lease message a worker sends, heartbeats, expiry,
//! adoption after a reconnect and the rebuild at boot. Port of
//! `apps/plugin-host/src/domain/lease-fence.ts` and the lease lifecycle of
//! `WorkstreamTurnSource` (`chat/sources/workstream.ts`).
//!
//! A lease is its `leases` row and nothing else: each step is one statement,
//! and the row lock decides every race. See "The worker hub" in
//! `docs/server.md`.

use anyhow::Result;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::domain::projector::lock_workstream;
use crate::domain::run_checkpoint::{
    mark_run_resumed, park_run_checkpoint, parked_reason, record_run_interruption, safe_point_of, RunCheckpoint, RunIdentity,
    MAX_RUN_RECOVERIES,
};
use crate::domain::store::append_workstream;
use crate::stream::publish_hint;

pub const LEASE_TTL: &str = "60 seconds";
const SYSTEM: &str = "system";

/// One workstream run's active lease.
#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub lease_id: String,
    pub run_id: String,
    pub runtime_id: String,
    pub workstream_id: String,
    pub epoch: i64,
    /// The `git` block a mirror lease was granted with; none for a shared checkout or a forge workspace.
    pub git: Option<Value>,
}

const RETURNING: &str = "l.id as lease_id, l.run_id, l.runtime_id, l.epoch::bigint as epoch, l.git, \
    (select workstream_id from runs where id = l.run_id) as workstream_id";

fn to_lease(row: &PgRow) -> sqlx::Result<Lease> {
    Ok(Lease {
        lease_id: row.try_get("lease_id")?,
        run_id: row.try_get("run_id")?,
        runtime_id: row.try_get("runtime_id")?,
        workstream_id: row.try_get::<Option<String>, _>("workstream_id")?.unwrap_or_default(),
        epoch: row.try_get("epoch")?,
        git: row.try_get::<Option<Value>, _>("git")?.map(|git| crate::db::stored_json(&git)).filter(|git| git.is_object()),
    })
}

/// The fence fields of a lease message, as the worker sent them.
pub struct Fence<'a> {
    pub run_id: Option<&'a str>,
    pub lease_id: Option<&'a str>,
    pub epoch: Option<i64>,
}

impl<'a> Fence<'a> {
    pub fn of(message: &'a Value) -> Fence<'a> {
        let epoch = message.get("epoch").and_then(Value::as_f64).filter(|epoch| epoch.fract() == 0.0).map(|epoch| epoch as i64);
        Fence { run_id: message.get("runId").and_then(Value::as_str), lease_id: message.get("leaseId").and_then(Value::as_str), epoch }
    }
}

/// `fenceLease`: the write must come from the runtime, lease and epoch of an
/// active, unexpired lease. A match renews it; anything else is stale.
pub async fn fence_lease(db: &PgPool, runtime_id: &str, fence: &Fence<'_>) -> sqlx::Result<Option<Lease>> {
    let (Some(run_id), Some(lease_id), Some(epoch)) = (fence.run_id, fence.lease_id, fence.epoch) else { return Ok(None) };
    let sql = format!(
        "update leases l set expires_at = now() + interval '{LEASE_TTL}'
          where l.id = $1 and l.run_id = $2 and l.epoch = $3 and l.runtime_id = $4 and l.status = 'active' and l.expires_at > now()
          returning {RETURNING}"
    );
    sqlx::query(&sql).bind(lease_id).bind(run_id).bind(epoch).bind(runtime_id).fetch_optional(db).await?.as_ref().map(to_lease).transpose()
}

/// `fenceLease` with `end`: the same fence, also completing the lease, so its
/// git token stops working before the pushed ref is read. The `complete`
/// message is stored with it, so a restart before the run is finished
/// finishes it from this (`recover`) instead of running it again.
pub async fn fence_lease_ending(db: &PgPool, runtime_id: &str, fence: &Fence<'_>, message: &Value) -> sqlx::Result<Option<Lease>> {
    let (Some(run_id), Some(lease_id), Some(epoch)) = (fence.run_id, fence.lease_id, fence.epoch) else { return Ok(None) };
    let sql = format!(
        "update leases l set expires_at = now() + interval '{LEASE_TTL}', status = 'completed', completion = jsonb_build_object('message', $5::jsonb)
          where l.id = $1 and l.run_id = $2 and l.epoch = $3 and l.runtime_id = $4 and l.status = 'active' and l.expires_at > now()
          returning {RETURNING}"
    );
    sqlx::query(&sql)
        .bind(lease_id)
        .bind(run_id)
        .bind(epoch)
        .bind(runtime_id)
        .bind(message)
        .fetch_optional(db)
        .await?
        .as_ref()
        .map(to_lease)
        .transpose()
}

/// A completion the control plane took and has not finished yet: the lease
/// it ended, the worker's `complete` message and, once its pushed commit was
/// integrated, that step's refusal (`Some(None)` when it succeeded).
pub struct TakenCompletion {
    pub lease: Lease,
    pub message: Value,
    pub integrated: Option<Option<String>>,
}

/// Record that a taken completion's pushed commit was integrated, so
/// finishing it again after a restart does not integrate it twice.
pub async fn note_integrated(db: &PgPool, lease_id: &str, refused: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("update leases set completion = completion || jsonb_build_object('integrated', true, 'refused', $2::text) where id = $1 and completion is not null")
        .bind(lease_id)
        .bind(refused)
        .execute(db)
        .await?;
    Ok(())
}

/// The run's latest lease, when it ended by taking a completion.
async fn taken_completion(db: &PgPool, run_id: &str) -> Result<Option<TakenCompletion>> {
    let row = sqlx::query(&format!("select {RETURNING}, l.status, l.completion from leases l where l.run_id = $1 order by l.epoch desc limit 1"))
        .bind(run_id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(None) };
    if row.try_get::<String, _>("status")? != "completed" {
        return Ok(None);
    }
    let Some(completion) = row.try_get::<Option<Value>, _>("completion")?.map(|value| crate::db::stored_json(&value)) else { return Ok(None) };
    let Some(message) = completion.get("message").filter(|message| message.is_object()).cloned() else { return Ok(None) };
    let integrated = (completion.get("integrated") == Some(&Value::Bool(true))).then(|| completion.get("refused").and_then(Value::as_str).map(str::to_string));
    Ok(Some(TakenCompletion { lease: to_lease(&row)?, message, integrated }))
}

async fn renew_lease(conn: &mut PgConnection, lease_id: &str) -> sqlx::Result<()> {
    sqlx::query(&format!("update leases set expires_at = now() + interval '{LEASE_TTL}' where id = $1 and status = 'active'"))
        .bind(lease_id)
        .execute(conn)
        .await?;
    Ok(())
}

async fn append(db: &PgPool, workstream_id: &str, kind: &str, payload: Value) -> Result<()> {
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, workstream_id, &[(kind, payload)], SYSTEM).await?;
    tx.commit().await?;
    Ok(())
}

async fn announce_runtime(db: &PgPool) -> Result<()> {
    let mut conn = db.acquire().await?;
    publish_hint(&mut conn, StreamHintKind::Runtime).await?;
    Ok(())
}

/// `onHeartbeat` after the fence: the run proved it is still there.
pub async fn heartbeat(db: &PgPool, runtime_id: &str, lease: &Lease) -> Result<()> {
    note_resumed(db, lease).await?;
    sqlx::query("update runtimes set last_seen = now() where id = $1").bind(runtime_id).execute(db).await?;
    Ok(())
}

/// `noteResumed`: the same worker process proved it still holds the lease
/// after an interruption; the resume is recorded once.
pub async fn note_resumed(db: &PgPool, lease: &Lease) -> Result<()> {
    let mut conn = db.acquire().await?;
    let Some(checkpoint) = mark_run_resumed(&mut conn, &lease.run_id).await? else { return Ok(()) };
    drop(conn);
    let reason = format!(
        "Resumed on the same worker after an interruption; continuing from {}.",
        safe_point_of(Some(&checkpoint), true)
    );
    let payload = json!({
        "runId": checkpoint.run_id,
        "reason": reason,
        "runtimeId": lease.runtime_id,
        "epoch": lease.epoch,
        "recovery": checkpoint.recoveries,
        "maxRecoveries": MAX_RUN_RECOVERIES,
        "branch": checkpoint.branch.clone().unwrap_or_default(),
        "worktree": checkpoint.worktree_path.clone().unwrap_or_default(),
        "safePoint": safe_point_of(Some(&checkpoint), false),
    });
    append(db, &lease.workstream_id, "run.resumed", payload).await
}

/// A run row as the lease lifecycle reads it.
struct Run {
    identity: RunIdentity,
    status: String,
}

const RUN_COLUMNS: &str = "r.id, r.workstream_id, r.branch, r.worktree_path, r.base_sha, r.status";

fn to_run(row: &PgRow) -> sqlx::Result<Run> {
    Ok(Run {
        identity: RunIdentity {
            id: row.try_get("id")?,
            workstream_id: row.try_get("workstream_id")?,
            branch: row.try_get("branch")?,
            worktree_path: row.try_get("worktree_path")?,
            base_sha: row.try_get("base_sha")?,
        },
        status: row.try_get("status")?,
    })
}

fn is_finished(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled")
}

/// `noteInterruption`: count it and show it in the run's own log.
async fn note_interruption(db: &PgPool, run: &RunIdentity, reason: &str, lease_kept: bool) -> Result<(RunCheckpoint, bool)> {
    let mut conn = db.acquire().await?;
    let checkpoint = record_run_interruption(&mut conn, run).await?;
    drop(conn);
    let recoverable = checkpoint.recoveries < MAX_RUN_RECOVERIES;
    let payload = json!({
        "runId": checkpoint.run_id,
        "reason": reason,
        "recoverable": recoverable,
        "leaseKept": lease_kept,
        "recoveries": checkpoint.recoveries,
        "maxRecoveries": MAX_RUN_RECOVERIES,
        "branch": checkpoint.branch.clone().unwrap_or_default(),
        "worktree": checkpoint.worktree_path.clone().unwrap_or_default(),
        "safePoint": safe_point_of(Some(&checkpoint), false),
        "stepsDone": checkpoint.steps_done,
        "stepsTotal": checkpoint.steps_total,
    });
    append(db, &run.workstream_id, "run.interrupted", payload).await?;
    Ok((checkpoint, recoverable))
}

/// `parkRun`: recovery is bounded out; the run waits for one explicit resume.
pub(crate) async fn park_run(db: &PgPool, run: &RunIdentity, checkpoint: &RunCheckpoint, reason: &str) -> Result<()> {
    let parked = parked_reason(checkpoint, reason);
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, &run.workstream_id).await?;
    let parking: Option<String> = sqlx::query_scalar(
        "update runs set runtime_id = null, error = $2, waiting = null, finished_at = now()
          where id = $1 and status not in ('completed','failed','cancelled') returning id",
    )
    .bind(&run.id)
    .bind(&parked)
    .fetch_optional(&mut *tx)
    .await?;
    if parking.is_some() {
        park_run_checkpoint(&mut tx, &run.id, &parked).await?;
        append_workstream(&mut tx, &run.workstream_id, &[("run.stalled", json!({ "runId": run.id, "reason": parked }))], SYSTEM).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// `interruptLease`: make the run's lease unusable, then requeue the run or park it.
async fn interrupt_lease(db: &PgPool, run: &RunIdentity, reason: &str) -> Result<bool> {
    sqlx::query("update leases set status = 'expired' where run_id = $1 and status = 'active'").bind(&run.id).execute(db).await?;
    let (checkpoint, recoverable) = note_interruption(db, run, reason, false).await?;
    if recoverable {
        sqlx::query(
            "update runs set runtime_id = null, error = null, waiting = null, finished_at = null
              where id = $1 and status not in ('completed','failed','cancelled')",
        )
        .bind(&run.id)
        .execute(db)
        .await?;
    } else {
        park_run(db, run, &checkpoint, reason).await?;
    }
    Ok(recoverable)
}

/// A lease that ran out, for the hub: the runtime whose slot it freed and the workstream whose chat changed.
pub struct Ended {
    pub runtime_id: String,
    pub workstream_id: String,
}

/// `expire`: end every lease whose time ran out and interrupt its run.
pub async fn expire(db: &PgPool) -> Result<Vec<Ended>> {
    let expired: Vec<(String, String)> =
        sqlx::query_as("update leases set status = 'expired' where status = 'active' and expires_at <= now() returning run_id, runtime_id")
            .fetch_all(db)
            .await?;
    let mut ended = Vec::new();
    for (run_id, runtime_id) in expired {
        let row = sqlx::query(&format!(
            "select {RUN_COLUMNS}, exists (select 1 from leases where run_id = r.id and status = 'active') as held from runs r where r.id = $1"
        ))
        .bind(&run_id)
        .fetch_optional(db)
        .await?;
        let Some(row) = row else { continue };
        // A newer lease of the same run is its current one; an older row lapsing changes nothing.
        if row.try_get::<bool, _>("held")? {
            continue;
        }
        let run = to_run(&row)?;
        if is_finished(&run.status) {
            continue;
        }
        interrupt_lease(db, &run.identity, "lease expired — worker stopped heartbeating").await?;
        announce_runtime(db).await?;
        ended.push(Ended { runtime_id, workstream_id: run.identity.workstream_id });
    }
    Ok(ended)
}

/// The soonest an active lease can run out, if any is held.
pub async fn next_expiry(db: &PgPool) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar("select extract(epoch from min(expires_at) - now())::float8 from leases where status = 'active'").fetch_one(db).await
}

/// `recover`: after a platform restart, give every in-flight run's lease a
/// fresh TTL so the same worker process can adopt it, and record the
/// interruption; a run with no active lease is requeued (or parked) now,
/// unless its completion was taken: that run is returned to be finished
/// from the completion, never run again.
pub async fn recover(db: &PgPool, reason: &str) -> Result<Recovered> {
    let rows = sqlx::query(&format!(
        "select {RUN_COLUMNS}, (select id from leases where run_id = r.id and status = 'active' order by created_at desc limit 1) as lease_id
           from runs r where r.status in ('leased','running')"
    ))
    .fetch_all(db)
    .await?;
    let mut marked = 0;
    let mut taken = Vec::new();
    for row in &rows {
        let run = to_run(row)?;
        match row.try_get::<Option<String>, _>("lease_id")? {
            None => {
                if let Some(completion) = taken_completion(db, &run.identity.id).await? {
                    taken.push(completion);
                    continue;
                }
                interrupt_lease(db, &run.identity, reason).await?;
            }
            Some(lease_id) => {
                note_interruption(db, &run.identity, reason, true).await?;
                renew_lease(&mut *db.acquire().await?, &lease_id).await?;
            }
        }
        marked += 1;
    }
    if marked > 0 {
        announce_runtime(db).await?;
    }
    Ok(Recovered { marked, taken })
}

/// What `recover` did: the runs it marked for recovery, and the taken
/// completions the restart cut short, which are left to be finished.
pub struct Recovered {
    pub marked: usize,
    pub taken: Vec<TakenCompletion>,
}

/// What a reconnecting worker says it is still running. `leases` (lease
/// ids) is exact; `runs` (run ids) is all an older worker sends, and it
/// cannot tell an old turn of a run from a newer lease of the same run.
#[derive(Clone, Copy, Default)]
pub struct Running<'a> {
    pub runs: Option<&'a [String]>,
    pub leases: Option<&'a [String]>,
}

impl Running<'_> {
    /// Whether the worker still runs this lease; unknown counts as yes.
    fn has(&self, lease_id: &str, run_id: &str) -> bool {
        match (self.leases, self.runs) {
            (Some(leases), _) => leases.iter().any(|id| id == lease_id),
            (None, Some(runs)) => runs.iter().any(|id| id == run_id),
            (None, None) => true,
        }
    }
}

/// `adopt`: take back the leases a reconnecting worker process is still
/// running. Only its own incarnation's work, only leases it says it still
/// runs, and only leases that did not run out while it was away.
pub async fn adopt(db: &PgPool, runtime_id: &str, incarnation: Option<&str>, running: Running<'_>) -> Result<usize> {
    let rows = sqlx::query(&format!(
        "select {RUN_COLUMNS}, l.id as lease_id, l.expires_at <= now() as lapsed, l.runtime_incarnation as lease_incarnation
           from leases l join runs r on r.id = l.run_id
          where l.runtime_id = $1 and l.status = 'active' and r.status in ('leased','running')"
    ))
    .bind(runtime_id)
    .fetch_all(db)
    .await?;
    let mut adopted = 0;
    for row in &rows {
        let run = to_run(row)?;
        let lease_incarnation: Option<String> = row.try_get::<Option<String>, _>("lease_incarnation")?.filter(|value| !value.is_empty());
        if let (Some(held), Some(incoming)) = (lease_incarnation.as_deref(), incarnation.filter(|value| !value.is_empty())) {
            if held != incoming {
                interrupt_lease(db, &run.identity, "the worker restarted while this run was in flight").await?;
                continue;
            }
        }
        let lease_id: String = row.try_get("lease_id")?;
        if !running.has(&lease_id, &run.identity.id) {
            interrupt_lease(db, &run.identity, "the worker no longer has this run in flight").await?;
            continue;
        }
        if row.try_get::<bool, _>("lapsed")? {
            interrupt_lease(db, &run.identity, "the lease expired while the worker was away").await?;
            continue;
        }
        renew_lease(&mut *db.acquire().await?, &lease_id).await?;
        adopted += 1;
    }
    Ok(adopted)
}
