use std::collections::HashSet;

use anyhow::Result;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgExecutor, PgPool, Row};

use crate::domain::{device_holds, made_devices};
use crate::domain::projector::lock_workstream;
use crate::domain::run_checkpoint::{
    ensure_run_checkpoint, mark_run_resumed, park_run_checkpoint, parked_reason, read_run_checkpoint, record_run_interruption, safe_point_of, RunCheckpoint, RunIdentity,
    MAX_RUN_RECOVERIES,
};
use crate::domain::store::append_workstream;
use crate::stream::publish_hint;

pub const LEASE_TTL: &str = "60 seconds";
const SYSTEM: &str = "system";

#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub lease_id: String,
    pub run_id: String,
    pub runtime_id: String,
    pub workstream_id: String,
    pub epoch: i64,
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

pub struct NewLease<'a> {
    pub lease_id: &'a str,
    pub run_id: &'a str,
    pub runtime_id: &'a str,
    pub tool_token: Option<&'a str>,
    pub incarnation: Option<&'a str>,
    pub git: Option<&'a Value>,
}

/// `None` when the run already has an active lease, also one that another transaction is opening right now, or when its made device is draining or gone.
pub async fn open_lease(db: impl PgExecutor<'_>, lease: &NewLease<'_>) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(&format!(
        "with device as (select state from made_devices where device_id = $3 for share)
         insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token, runtime_incarnation, git)
         select $1, $2, $3, coalesce(max(epoch), 0) + 1, now() + interval '{LEASE_TTL}', $4, $5, $6::jsonb from leases where run_id = $2
         having not exists (select 1 from device where state in ('draining', 'gone'))
         on conflict (run_id) where status = 'active' do nothing
         returning epoch"
    ))
    .bind(lease.lease_id)
    .bind(lease.run_id)
    .bind(lease.runtime_id)
    .bind(lease.tool_token)
    .bind(lease.incarnation)
    .bind(lease.git)
    .fetch_optional(db)
    .await
}

/// Ends the lease that asked for a switch and opens the next one on the computer that was made ready, all at once: the
/// run is never without a holder and never has two. `None` when the switch or the lease ended first; nothing changed then.
pub async fn move_lease(db: &PgPool, switch_id: &str, next: &NewLease<'_>, needs: &Value) -> Result<Option<i32>> {
    let mut tx = db.begin().await?;
    let workstream_id: Option<String> = sqlx::query_scalar("select workstream_id from runs where id = $1").bind(next.run_id).fetch_optional(&mut *tx).await?;
    let Some(workstream_id) = workstream_id else { return Ok(None) };
    lock_workstream(&mut tx, &workstream_id).await?;
    let ended: Option<String> = sqlx::query_scalar(
        "with switch as (
           update env_switches set status = 'committed', committed_at = now(), detail = null
            where id = $1 and run_id = $2 and to_runtime_id = $3 and to_incarnation = $4 and package_sha256 is not null
              and status in ('preparing', 'ready')
           returning lease_id)
         update leases l set status = 'moved' from switch
          where l.id = switch.lease_id and l.run_id = $2 and l.status = 'active' and l.expires_at > now()
         returning l.runtime_id",
    )
    .bind(switch_id)
    .bind(next.run_id)
    .bind(next.runtime_id)
    .bind(next.incarnation)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(from) = ended else { return Ok(None) };
    let running: Option<String> = sqlx::query_scalar("update runs set runtime_id = $2, needs = $3 where id = $1 and status in ('leased','running') returning id")
        .bind(next.run_id)
        .bind(next.runtime_id)
        .bind(needs)
        .fetch_optional(&mut *tx)
        .await?;
    if running.is_none() {
        return Ok(None);
    }
    let Some(epoch) = open_lease(&mut *tx, next).await? else { return Ok(None) };
    if !device_holds::arrive(&mut tx, switch_id, next.lease_id, next.runtime_id, needs).await? {
        return Ok(None);
    }
    made_devices::moved(&mut tx, &workstream_id, &from, next.runtime_id).await?;
    let held: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("select rt.name, w.unpushed_sha from workstreams w left join runtimes rt on rt.id = w.unpushed_runtime_id where w.id = $1 and w.unpushed_runtime_id = $2")
            .bind(&workstream_id)
            .bind(&from)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((name, sha)) = held {
        let payload = json!({ "reason": "moved", "runtimeName": name.unwrap_or(from), "sha": sha.unwrap_or_default() });
        append_workstream(&mut tx, &workstream_id, &[("workstream.unpushed.cleared", payload)], SYSTEM).await?;
    }
    tx.commit().await?;
    Ok(Some(epoch))
}

/// Ends the lease of a run that could not start, so the run is recovered like any other that lost its computer.
pub async fn give_up(db: &PgPool, run_id: &str, reason: &str) -> Result<()> {
    let row = sqlx::query(&format!("select {RUN_COLUMNS}, l.id as lease_id from leases l join runs r on r.id = l.run_id where l.run_id = $1 and l.status = 'active'"))
        .bind(run_id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(()) };
    let mut tx = db.begin().await?;
    interrupt_lease(&mut tx, row.try_get("lease_id")?, &to_run(&row)?, reason).await?;
    Ok(tx.commit().await?)
}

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

pub async fn fence_lease(db: &PgPool, runtime_id: &str, fence: &Fence<'_>) -> sqlx::Result<Option<Lease>> {
    let (Some(run_id), Some(lease_id), Some(epoch)) = (fence.run_id, fence.lease_id, fence.epoch) else { return Ok(None) };
    let sql = format!(
        "update leases l set expires_at = now() + interval '{LEASE_TTL}'
          where l.id = $1 and l.run_id = $2 and l.epoch = $3 and l.runtime_id = $4 and l.status = 'active' and l.expires_at > now()
          returning {RETURNING}"
    );
    sqlx::query(&sql).bind(lease_id).bind(run_id).bind(epoch).bind(runtime_id).fetch_optional(db).await?.as_ref().map(to_lease).transpose()
}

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

pub struct TakenCompletion {
    pub lease: Lease,
    pub message: Value,
    pub integrated: Option<Option<String>>,
}

pub async fn note_integrated(db: &PgPool, lease_id: &str, refused: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("update leases set completion = completion || jsonb_build_object('integrated', true, 'refused', $2::text) where id = $1 and completion is not null")
        .bind(lease_id)
        .bind(refused)
        .execute(db)
        .await?;
    Ok(())
}

/// The runs that a message stopped and whose partial work is still being kept: by the worker, or by the ending that was taken.
/// A computer that is gone counts until its lease runs out.
pub const STOPPING_RUNS: &str = "select s.run_id from run_steering_interrupts s join leases l on l.run_id = s.run_id
      and (l.status = 'active' or l.status = 'completed' and l.completion is not null)";

/// The completions that were taken while their run has not ended yet.
pub async fn taken_completions(db: &PgPool) -> Result<Vec<TakenCompletion>> {
    let rows = sqlx::query(&format!(
        "select {RETURNING}, l.completion from leases l join runs r on r.id = l.run_id
          where l.status = 'completed' and (r.status in ('leased','running') or r.id in (select run_id from run_steering_interrupts)) and l.epoch = (select max(epoch) from leases where run_id = r.id)
          order by l.created_at"
    ))
    .fetch_all(db)
    .await?;
    let mut taken = Vec::new();
    for row in &rows {
        let completion = row.try_get::<Option<Value>, _>("completion")?.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null);
        let Some(message) = completion.get("message").filter(|message| message.is_object()).cloned() else { continue };
        let integrated = (completion.get("integrated") == Some(&Value::Bool(true))).then(|| completion.get("refused").and_then(Value::as_str).map(str::to_string));
        taken.push(TakenCompletion { lease: to_lease(row)?, message, integrated });
    }
    Ok(taken)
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

pub async fn heartbeat(db: &PgPool, runtime_id: &str, lease: &Lease) -> Result<()> {
    note_resumed(db, lease).await?;
    sqlx::query("update runtimes set last_seen = now() where id = $1").bind(runtime_id).execute(db).await?;
    Ok(())
}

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

const RUN_COLUMNS: &str = "r.id, r.workstream_id, r.branch, r.worktree_path, r.base_sha";

fn to_run(row: &PgRow) -> sqlx::Result<RunIdentity> {
    Ok(RunIdentity {
        id: row.try_get("id")?,
        workstream_id: row.try_get("workstream_id")?,
        branch: row.try_get("branch")?,
        worktree_path: row.try_get("worktree_path")?,
        base_sha: row.try_get("base_sha")?,
    })
}

async fn note_interruption(tx: &mut PgConnection, run: &RunIdentity, reason: &str, lease_kept: bool) -> Result<(RunCheckpoint, bool)> {
    let checkpoint = record_run_interruption(&mut *tx, run).await?;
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
    append_workstream(tx, &run.workstream_id, &[("run.interrupted", payload)], SYSTEM).await?;
    Ok((checkpoint, recoverable))
}

/// Stops a run that nothing recovers by itself any more; resuming it continues from its last safe point.
pub(crate) async fn park_run(tx: &mut PgConnection, run: &RunIdentity, parked: &str) -> Result<()> {
    lock_workstream(&mut *tx, &run.workstream_id).await?;
    let parking: Option<String> = sqlx::query_scalar(
        "update runs set runtime_id = null, error = $2, waiting = null, finished_at = now()
          where id = $1 and status not in ('completed','failed','cancelled') returning id",
    )
    .bind(&run.id)
    .bind(parked)
    .fetch_optional(&mut *tx)
    .await?;
    if parking.is_some() {
        park_run_checkpoint(&mut *tx, &run.id, parked).await?;
        append_workstream(tx, &run.workstream_id, &[("run.stalled", json!({ "runId": run.id, "reason": parked }))], SYSTEM).await?;
    }
    Ok(())
}

/// Locks the workstreams that have a run on a device. What ends the device does so before it writes the device's row,
/// since a run that moves away has its workstream locked when it comes to that row.
pub async fn lock_workstreams_on(tx: &mut PgConnection, runtime_id: &str) -> sqlx::Result<()> {
    let working: Vec<String> =
        sqlx::query_scalar("select distinct r.workstream_id from leases l join runs r on r.id = l.run_id where l.runtime_id = $1 and l.status = 'active' order by 1")
            .bind(runtime_id)
            .fetch_all(&mut *tx)
            .await?;
    for workstream_id in working {
        lock_workstream(&mut *tx, &workstream_id).await?;
    }
    Ok(())
}

/// Ends the leases of a device that is gone, as part of the transaction that says it is.
pub async fn end_with_device(tx: &mut PgConnection, runtime_id: &str, reason: &str) -> Result<()> {
    let rows = sqlx::query(&format!("select {RUN_COLUMNS}, l.id as lease_id from leases l join runs r on r.id = l.run_id where l.runtime_id = $1 and l.status = 'active'"))
        .bind(runtime_id)
        .fetch_all(&mut *tx)
        .await?;
    for row in rows {
        interrupt_lease(tx, row.try_get("lease_id")?, &to_run(&row)?, reason).await?;
    }
    Ok(())
}

async fn interrupt_lease(tx: &mut PgConnection, lease_id: &str, run: &RunIdentity, reason: &str) -> Result<()> {
    lock_workstream(&mut *tx, &run.workstream_id).await?;
    let ended: Option<i32> =
        sqlx::query_scalar("update leases set status = 'expired' where id = $1 and status = 'active' returning epoch").bind(lease_id).fetch_optional(&mut *tx).await?;
    if let Some(epoch) = ended {
        interrupt_run(tx, run, Some(epoch), reason).await?;
    }
    Ok(())
}

/// Interrupts a run that lost the lease of `epoch`. `false`, with nothing written, when the run finished or was leased again since.
async fn interrupt_run(tx: &mut PgConnection, run: &RunIdentity, epoch: Option<i32>, reason: &str) -> Result<bool> {
    lock_workstream(&mut *tx, &run.workstream_id).await?;
    let current: bool = sqlx::query_scalar(
        "select exists (select 1 from runs where id = $1 and status not in ('completed','failed','cancelled'))
            and not exists (select 1 from leases where run_id = $1 and epoch > $2)",
    )
    .bind(&run.id)
    .bind(epoch)
    .fetch_one(&mut *tx)
    .await?;
    if !current {
        return Ok(false);
    }
    let (checkpoint, recoverable) = note_interruption(&mut *tx, run, reason, false).await?;
    if recoverable {
        sqlx::query(
            "update runs set runtime_id = null, error = null, waiting = null, finished_at = null
              where id = $1 and status not in ('completed','failed','cancelled')",
        )
        .bind(&run.id)
        .execute(tx)
        .await?;
    } else {
        park_run(tx, run, &parked_reason(&checkpoint, reason)).await?;
    }
    Ok(true)
}

pub struct Ended {
    pub runtime_id: String,
    pub workstream_id: String,
}

/// Ends the leases whose time ran out, each together with what that means for its run. One that cannot end yet stays
/// active, does not hold back the others, and is tried again by the next call.
pub async fn expire(db: &PgPool) -> Result<Vec<Ended>> {
    let rows = sqlx::query(&format!(
        "select {RUN_COLUMNS}, l.id as lease_id, l.runtime_id from leases l left join runs r on r.id = l.run_id
          where l.status = 'active' and l.expires_at <= now() order by l.expires_at"
    ))
    .fetch_all(db)
    .await?;
    let mut ended = Vec::new();
    for row in &rows {
        let lease_id: String = row.try_get("lease_id")?;
        let run = row.try_get::<Option<String>, _>("id")?.map(|_| to_run(row)).transpose()?;
        match expire_one(db, &lease_id, run.as_ref()).await {
            Ok(true) => ended.push(Ended { runtime_id: row.try_get("runtime_id")?, workstream_id: run.map(|run| run.workstream_id).unwrap_or_default() }),
            Ok(false) => {}
            Err(err) => eprintln!("[server] could not end the lapsed lease {lease_id} yet: {err:#}"),
        }
    }
    if !ended.is_empty() {
        announce_runtime(db).await?;
    }
    Ok(ended)
}

/// Whether the run was interrupted. `None` as the run when it was deleted.
async fn expire_one(db: &PgPool, lease_id: &str, run: Option<&RunIdentity>) -> Result<bool> {
    let mut tx = db.begin().await?;
    if let Some(run) = run {
        lock_workstream(&mut tx, &run.workstream_id).await?;
    }
    let epoch: Option<i32> = sqlx::query_scalar("update leases set status = 'expired' where id = $1 and status = 'active' and expires_at <= now() returning epoch")
        .bind(lease_id)
        .fetch_optional(&mut *tx)
        .await?;
    let interrupted = match (epoch, run) {
        (Some(epoch), Some(run)) => interrupt_run(&mut tx, run, Some(epoch), "lease expired — worker stopped heartbeating").await?,
        _ => false,
    };
    tx.commit().await?;
    Ok(interrupted)
}

pub const PROGRESS_MINUTES: i32 = 60;

/// When each different thing in a turn's events (`e`) first happened, `at`, and `since`. Repeating the same step is not
/// progress, and neither is thinking.
pub fn last_progress(events: &str, since: &str) -> String {
    format!(
        "select min(e.created_at) as at from events e
          where {events} and e.created_at >= {since} and e.type not in ('agent.thinking','run.interrupted','run.resumed')
          group by e.type, e.payload - '{{runId,callId,durationMs}}'::text[]
         union all select {since}"
    )
}

/// When the run last did something it had not done before under this lease. Null while it waits for a person or for
/// another computer.
fn run_progress() -> String {
    let steps = last_progress("e.run_id = l.run_id", "l.created_at");
    format!(
        "select max(at) from ({steps} union all select max(a.resolved_at) from approvals a where a.run_id = l.run_id) steps
   where not exists (select 1 from approvals a where a.run_id = l.run_id and a.status = 'pending')
     and not exists (select 1 from env_switches s where s.run_id = l.run_id and s.status in ('preparing','ready'))"
    )
}

/// Parks the runs that kept a computer busy for an hour without getting any further.
pub async fn park_stuck(db: &PgPool) -> Result<Vec<(String, Ended)>> {
    let last_progress = run_progress();
    let stuck = |lease: Option<&str>| {
        format!(
            "select {RUN_COLUMNS}, l.id as lease_id, l.runtime_id from leases l join runs r on r.id = l.run_id
              where l.status = 'active' and r.status in ('leased','running') and l.created_at < now() - make_interval(mins => {PROGRESS_MINUTES})
                and ({last_progress}) < now() - make_interval(mins => {PROGRESS_MINUTES}){}",
            if lease.is_some() { " and l.id = $1 for update of l" } else { "" }
        )
    };
    let mut parked = Vec::new();
    for row in sqlx::query(&stuck(None)).fetch_all(db).await? {
        let (lease_id, run): (String, RunIdentity) = (row.try_get("lease_id")?, to_run(&row)?);
        let mut tx = db.begin().await?;
        lock_workstream(&mut tx, &run.workstream_id).await?;
        if sqlx::query(&stuck(Some(&lease_id))).bind(&lease_id).fetch_optional(&mut *tx).await?.is_none() {
            continue;
        }
        sqlx::query("update leases set status = 'expired' where id = $1").bind(&lease_id).execute(&mut *tx).await?;
        ensure_run_checkpoint(&mut tx, &run).await?;
        let checkpoint = read_run_checkpoint(&mut tx, &run.id).await?;
        let reason = format!(
            "No progress for {PROGRESS_MINUTES} minutes: the worker was busy but did nothing new. Resume this run to continue from {}.",
            safe_point_of(checkpoint.as_ref(), false)
        );
        park_run(&mut tx, &run, &reason).await?;
        tx.commit().await?;
        announce_runtime(db).await?;
        parked.push((run.id, Ended { runtime_id: row.try_get("runtime_id")?, workstream_id: run.workstream_id }));
    }
    Ok(parked)
}

pub async fn next_expiry(db: &PgPool) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar("select extract(epoch from min(expires_at) - now())::float8 from leases where status = 'active' and expires_at > now()").fetch_one(db).await
}

/// Marks the runs that were in flight when the server stopped, except those whose completion was taken: they only have to end.
pub async fn recover(db: &PgPool, reason: &str) -> Result<usize> {
    let taken: HashSet<String> = taken_completions(db).await?.into_iter().map(|taken| taken.lease.run_id).collect();
    let rows = sqlx::query(&format!(
        "select {RUN_COLUMNS}, (select id from leases where run_id = r.id and status = 'active' order by created_at desc limit 1) as lease_id
           from runs r where r.status in ('leased','running')"
    ))
    .fetch_all(db)
    .await?;
    let mut marked = 0;
    for row in &rows {
        let run = to_run(row)?;
        if taken.contains(&run.id) {
            continue;
        }
        match row.try_get::<Option<String>, _>("lease_id")? {
            None => {
                let mut tx = db.begin().await?;
                interrupt_run(&mut tx, &run, None, reason).await?;
                tx.commit().await?;
            }
            Some(lease_id) => {
                let mut tx = db.begin().await?;
                note_interruption(&mut tx, &run, reason, true).await?;
                renew_lease(&mut tx, &lease_id).await?;
                tx.commit().await?;
            }
        }
        marked += 1;
    }
    if marked > 0 {
        announce_runtime(db).await?;
    }
    Ok(marked)
}

#[derive(Clone, Copy, Default)]
pub struct Running<'a> {
    pub runs: Option<&'a [String]>,
    pub leases: Option<&'a [String]>,
}

impl Running<'_> {
    fn has(&self, lease_id: &str, run_id: &str) -> bool {
        match (self.leases, self.runs) {
            (Some(leases), _) => leases.iter().any(|id| id == lease_id),
            (None, Some(runs)) => runs.iter().any(|id| id == run_id),
            (None, None) => true,
        }
    }
}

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
        let lease_id: String = row.try_get("lease_id")?;
        let lease_incarnation: Option<String> = row.try_get::<Option<String>, _>("lease_incarnation")?.filter(|value| !value.is_empty());
        let restarted = lease_incarnation.as_deref().zip(incarnation.filter(|value| !value.is_empty())).is_some_and(|(held, incoming)| held != incoming);
        let over = if restarted {
            Some("the worker restarted while this run was in flight")
        } else if !running.has(&lease_id, &run.id) {
            Some("the worker no longer has this run in flight")
        } else if row.try_get::<bool, _>("lapsed")? {
            Some("the lease expired while the worker was away")
        } else {
            None
        };
        let mut tx = db.begin().await?;
        match over {
            Some(reason) => interrupt_lease(&mut tx, &lease_id, &run, reason).await?,
            None => {
                renew_lease(&mut tx, &lease_id).await?;
                adopted += 1;
            }
        }
        tx.commit().await?;
    }
    Ok(adopted)
}
