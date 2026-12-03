//! A run's recovery point across a restart or a lost worker. Port of the
//! parts of `apps/api/src/domain/run-checkpoint.ts` the lease lifecycle
//! (`domain/lease_fence.rs`) uses; the grant, the event fold and the resume
//! action stay TypeScript with their callers.

use autopilot_contracts::js;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

pub const MAX_RUN_RECOVERIES: i32 = 3;

/// One run's recovery point, as stored in `run_checkpoints`.
#[derive(Clone, Debug)]
pub struct RunCheckpoint {
    pub run_id: String,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub head_sha: Option<String>,
    pub local_head_sha: Option<String>,
    pub steps_done: i32,
    pub steps_total: i32,
    pub safe_event_seq: Option<i64>,
    pub safe_point: String,
    pub recoveries: i32,
    pub parked_reason: Option<String>,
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
        branch: row.try_get("branch")?,
        worktree_path: row.try_get("worktree_path")?,
        head_sha: row.try_get("head_sha")?,
        local_head_sha: row.try_get("local_head_sha")?,
        steps_done: row.try_get("steps_done")?,
        steps_total: row.try_get("steps_total")?,
        safe_event_seq: row.try_get("safe_event_seq")?,
        safe_point: row.try_get("safe_point")?,
        recoveries: row.try_get("recoveries")?,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint() -> RunCheckpoint {
        RunCheckpoint {
            run_id: "r".into(),
            branch: None,
            worktree_path: None,
            head_sha: None,
            local_head_sha: None,
            steps_done: 0,
            steps_total: 0,
            safe_event_seq: None,
            safe_point: String::new(),
            recoveries: 0,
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
