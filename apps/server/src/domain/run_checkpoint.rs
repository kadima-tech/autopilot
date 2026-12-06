//! A run's recovery point across a restart or a lost worker. Port of
//! `apps/plugin-host/src/domain/run-checkpoint.ts` for the lease lifecycle
//! (`domain/lease_fence.rs`), the grant (`saveRunCheckpoint`,
//! `recordRunRecovery`) and the event fold (`observeCheckpointEvent`); the
//! resume action (`reopenParkedRun`) stays TypeScript with its caller.

use autopilot_contracts::js;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

pub const MAX_RUN_RECOVERIES: i32 = 3;

/// One run's recovery point, as stored in `run_checkpoints`.
#[derive(Clone, Debug)]
pub struct RunCheckpoint {
    pub run_id: String,
    pub workstream_id: String,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub local_head_sha: Option<String>,
    pub steps_done: i32,
    pub steps_total: i32,
    pub safe_event_seq: Option<i64>,
    pub safe_point: String,
    pub resume_session_id: Option<String>,
    pub interruptions: i32,
    pub recoveries: i32,
    pub last_interrupted_at: Option<DateTime<Utc>>,
    pub last_resumed_at: Option<DateTime<Utc>>,
    pub parked_reason: Option<String>,
}

impl RunCheckpoint {
    /// The grant's `recovered`: interrupted since it was last resumed.
    pub fn interrupted_since_resumed(&self) -> bool {
        match (self.last_interrupted_at, self.last_resumed_at) {
            (Some(interrupted), Some(resumed)) => resumed < interrupted,
            (Some(_), None) => true,
            _ => false,
        }
    }
}

/// The run columns a checkpoint is first made from.
pub struct RunIdentity {
    pub id: String,
    pub workstream_id: String,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub base_sha: Option<String>,
}

fn to_checkpoint(row: &PgRow) -> sqlx::Result<RunCheckpoint> {
    Ok(RunCheckpoint {
        run_id: row.try_get("run_id")?,
        workstream_id: row.try_get("workstream_id")?,
        branch: row.try_get("branch")?,
        worktree_path: row.try_get("worktree_path")?,
        base_sha: row.try_get("base_sha")?,
        head_sha: row.try_get("head_sha")?,
        local_head_sha: row.try_get("local_head_sha")?,
        steps_done: row.try_get("steps_done")?,
        steps_total: row.try_get("steps_total")?,
        safe_event_seq: row.try_get("safe_event_seq")?,
        safe_point: row.try_get("safe_point")?,
        resume_session_id: row.try_get("resume_session_id")?,
        interruptions: row.try_get("interruptions")?,
        recoveries: row.try_get("recoveries")?,
        last_interrupted_at: row.try_get("last_interrupted_at")?,
        last_resumed_at: row.try_get("last_resumed_at")?,
        parked_reason: row.try_get("parked_reason")?,
    })
}

pub async fn read_run_checkpoint(conn: &mut PgConnection, run_id: &str) -> sqlx::Result<Option<RunCheckpoint>> {
    sqlx::query("select * from run_checkpoints where run_id = $1").bind(run_id).fetch_optional(conn).await?.as_ref().map(to_checkpoint).transpose()
}

fn short(sha: &str) -> String {
    js::truncate(sha, 12)
}

fn present(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

/// `safePointOf`: the furthest durable point of a run, in words. A commit
/// counts only where it was made; elsewhere the point is the newest commit
/// known to have left that computer.
pub fn safe_point_of(checkpoint: Option<&RunCheckpoint>, on_same_computer: bool) -> String {
    let Some(cp) = checkpoint else { return "the run's start".into() };
    let head = present(&cp.head_sha);
    let local = present(&cp.local_head_sha).filter(|local| Some(*local) != cp.head_sha.as_deref());
    if let Some(local) = local {
        if on_same_computer {
            return format!("commit {}", short(local));
        }
        let from = head.map_or_else(|| "the run's start".to_string(), |head| format!("commit {}", short(head)));
        return format!("{from}; its commits up to {} may exist only on the computer that ran it", short(local));
    }
    if let Some(head) = head {
        return format!("commit {}", short(head));
    }
    if cp.steps_done > 0 {
        return if cp.steps_total > 0 { format!("step {} of {}", cp.steps_done, cp.steps_total) } else { format!("step {}", cp.steps_done) };
    }
    if let Some(seq) = cp.safe_event_seq {
        return format!("event #{seq}");
    }
    "the run's start".into()
}

/// `parkedReason`: what waits for a person once automatic recovery is bounded out.
pub fn parked_reason(checkpoint: &RunCheckpoint, last_reason: &str) -> String {
    let attempts = checkpoint.recoveries.max(1);
    format!(
        "Parked after {attempts} automatic recovery attempt{} (last interruption: {last_reason}). Resume this run to continue from {}; no new branch, worktree or pull request will be opened.",
        if attempts == 1 { "" } else { "s" },
        safe_point_of(Some(checkpoint), false)
    )
}

/// `ensureRunCheckpoint`: a checkpoint for the run, made from its row when it has none.
async fn ensure_run_checkpoint(conn: &mut PgConnection, run: &RunIdentity) -> sqlx::Result<()> {
    if read_run_checkpoint(conn, &run.id).await?.is_some() {
        return Ok(());
    }
    sqlx::query(
        "insert into run_checkpoints (run_id, workstream_id, branch, worktree_path, base_sha, head_sha, resume_session_id)
         values ($1,$2,$3,$4,$5,null,null)
         on conflict (run_id) do update set
           workstream_id = excluded.workstream_id,
           branch = coalesce(excluded.branch, run_checkpoints.branch),
           worktree_path = coalesce(excluded.worktree_path, run_checkpoints.worktree_path),
           base_sha = coalesce(excluded.base_sha, run_checkpoints.base_sha),
           updated_at = now()",
    )
    .bind(&run.id)
    .bind(&run.workstream_id)
    .bind(&run.branch)
    .bind(&run.worktree_path)
    .bind(&run.base_sha)
    .execute(conn)
    .await?;
    Ok(())
}

/// `recordRunInterruption`: count one interruption and name the point the run continues from.
pub async fn record_run_interruption(conn: &mut PgConnection, run: &RunIdentity) -> sqlx::Result<RunCheckpoint> {
    ensure_run_checkpoint(conn, run).await?;
    sqlx::query("update run_checkpoints set interruptions = interruptions + 1, last_interrupted_at = now(), updated_at = now() where run_id = $1")
        .bind(&run.id)
        .execute(&mut *conn)
        .await?;
    let mut cp = read_run_checkpoint(conn, &run.id).await?.ok_or(sqlx::Error::RowNotFound)?;
    // A more specific point an earlier interruption recorded stays when this one has nothing newer.
    let describes = present(&cp.head_sha).is_some() || cp.steps_done > 0 || cp.safe_event_seq.is_some();
    let safe = if describes || cp.safe_point.is_empty() { safe_point_of(Some(&cp), false) } else { cp.safe_point.clone() };
    sqlx::query("update run_checkpoints set safe_point = $2, updated_at = now() where run_id = $1").bind(&run.id).bind(&safe).execute(conn).await?;
    cp.safe_point = safe;
    Ok(cp)
}

/// `markRunResumed`: stamp a reconnect to the same lease as a resume, once per interruption.
pub async fn mark_run_resumed(conn: &mut PgConnection, run_id: &str) -> sqlx::Result<Option<RunCheckpoint>> {
    sqlx::query(
        "update run_checkpoints set last_resumed_at = now(), updated_at = now()
         where run_id = $1 and last_interrupted_at is not null
           and (last_resumed_at is null or last_resumed_at < last_interrupted_at)
         returning *",
    )
    .bind(run_id)
    .fetch_optional(conn)
    .await?
    .as_ref()
    .map(to_checkpoint)
    .transpose()
}

/// `parkRunCheckpoint`: automatic recovery is exhausted; one explicit resume is left.
pub async fn park_run_checkpoint(conn: &mut PgConnection, run_id: &str, reason: &str) -> sqlx::Result<()> {
    sqlx::query("update run_checkpoints set parked_reason = $2, updated_at = now() where run_id = $1").bind(run_id).bind(reason).execute(conn).await?;
    Ok(())
}

/// What a grant records of a run's identity; an absent value keeps the stored one.
#[derive(Default)]
pub struct CheckpointIdentity<'a> {
    pub run_id: &'a str,
    pub workstream_id: &'a str,
    pub branch: Option<&'a str>,
    pub worktree_path: Option<&'a str>,
    pub base_sha: Option<&'a str>,
    pub head_sha: Option<&'a str>,
    pub resume_session_id: Option<&'a str>,
}

/// `saveRunCheckpoint`: create or refresh the identity part of a checkpoint,
/// never erasing the last safe point.
pub async fn save_run_checkpoint(conn: &mut PgConnection, identity: &CheckpointIdentity<'_>) -> sqlx::Result<RunCheckpoint> {
    let row = sqlx::query(
        "insert into run_checkpoints (run_id, workstream_id, branch, worktree_path, base_sha, head_sha, resume_session_id)
         values ($1,$2,$3,$4,$5,$6,$7)
         on conflict (run_id) do update set
           workstream_id = excluded.workstream_id,
           branch = coalesce(excluded.branch, run_checkpoints.branch),
           worktree_path = coalesce(excluded.worktree_path, run_checkpoints.worktree_path),
           base_sha = coalesce(excluded.base_sha, run_checkpoints.base_sha),
           head_sha = coalesce(excluded.head_sha, run_checkpoints.head_sha),
           resume_session_id = coalesce(excluded.resume_session_id, run_checkpoints.resume_session_id),
           updated_at = now()
         returning *",
    )
    .bind(identity.run_id)
    .bind(identity.workstream_id)
    .bind(identity.branch)
    .bind(identity.worktree_path)
    .bind(identity.base_sha)
    .bind(identity.head_sha)
    .bind(identity.resume_session_id)
    .fetch_one(conn)
    .await?;
    to_checkpoint(&row)
}

/// `recordRunRecovery`: count one automatic recovery and stamp the resume, when a recovered run is leased again.
pub async fn record_run_recovery(conn: &mut PgConnection, run_id: &str) -> sqlx::Result<Option<RunCheckpoint>> {
    sqlx::query(
        "update run_checkpoints set recoveries = recoveries + 1, last_resumed_at = now(), parked_reason = null, updated_at = now()
         where run_id = $1 returning *",
    )
    .bind(run_id)
    .fetch_optional(conn)
    .await?
    .as_ref()
    .map(to_checkpoint)
    .transpose()
}

/// `Number(x)` truncated, as the fold reads a step: finite and positive, else 0.
fn positive_count(value: Option<&Value>) -> i64 {
    let number = match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if js::trim(text).is_empty() => 0.0,
        Some(Value::String(text)) => js::trim(text).parse::<f64>().unwrap_or(f64::NAN),
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => f64::NAN,
    };
    if number.is_finite() && number > 0.0 { number.trunc() as i64 } else { 0 }
}

/// `observeCheckpointEvent`: fold one durable worker event into the checkpoint.
pub async fn observe_checkpoint_event(conn: &mut PgConnection, run_id: &str, kind: &str, payload: &Value, seq: Option<i64>) -> sqlx::Result<()> {
    if read_run_checkpoint(conn, run_id).await?.is_none() {
        return Ok(());
    }
    let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_string);
    let step = if kind == "run.progress" { positive_count(payload.get("step")) } else { 0 };
    let total = positive_count(payload.get("total"));
    let commit = if kind == "git.commit" { text("sha") } else { None };
    let pushed = if kind == "git.pushed" { text("sha") } else { None };
    let session = if kind == "session.started" { text("sessionId") } else { None };
    sqlx::query(
        "update run_checkpoints set
           steps_done = greatest(steps_done, $2),
           steps_total = greatest(steps_total, $3),
           local_head_sha = coalesce($4, local_head_sha),
           head_sha = coalesce($7, head_sha),
           resume_session_id = coalesce($5, resume_session_id),
           safe_event_seq = greatest(coalesce(safe_event_seq, 0), $6),
           updated_at = now()
         where run_id = $1",
    )
    .bind(run_id)
    .bind(step as i32)
    .bind(total as i32)
    .bind(commit)
    .bind(session)
    .bind(seq.unwrap_or(0))
    .bind(pushed)
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint() -> RunCheckpoint {
        RunCheckpoint {
            run_id: "r".into(),
            workstream_id: "w".into(),
            branch: None,
            worktree_path: None,
            base_sha: None,
            head_sha: None,
            local_head_sha: None,
            steps_done: 0,
            steps_total: 0,
            safe_event_seq: None,
            safe_point: String::new(),
            resume_session_id: None,
            interruptions: 0,
            recoveries: 0,
            last_interrupted_at: None,
            last_resumed_at: None,
            parked_reason: None,
        }
    }

    #[test]
    fn the_safe_point_is_the_furthest_durable_one() {
        let mut cp = checkpoint();
        assert_eq!(safe_point_of(None, false), "the run's start");
        assert_eq!(safe_point_of(Some(&cp), false), "the run's start");
        cp.safe_event_seq = Some(7);
        assert_eq!(safe_point_of(Some(&cp), false), "event #7");
        cp.steps_done = 2;
        assert_eq!(safe_point_of(Some(&cp), false), "step 2");
        cp.steps_total = 5;
        assert_eq!(safe_point_of(Some(&cp), false), "step 2 of 5");
        cp.head_sha = Some("0123456789abcdef".into());
        assert_eq!(safe_point_of(Some(&cp), false), "commit 0123456789ab");
        cp.local_head_sha = Some("fedcba9876543210".into());
        assert_eq!(safe_point_of(Some(&cp), true), "commit fedcba987654");
        assert_eq!(
            safe_point_of(Some(&cp), false),
            "commit 0123456789ab; its commits up to fedcba987654 may exist only on the computer that ran it"
        );
        assert_eq!(
            parked_reason(&cp, "lease expired"),
            "Parked after 1 automatic recovery attempt (last interruption: lease expired). Resume this run to continue from commit 0123456789ab; its commits up to fedcba987654 may exist only on the computer that ran it; no new branch, worktree or pull request will be opened."
        );
        cp.recoveries = 3;
        assert!(parked_reason(&cp, "x").starts_with("Parked after 3 automatic recovery attempts"));
    }
}
