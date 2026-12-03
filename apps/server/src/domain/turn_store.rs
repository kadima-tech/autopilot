//! The turns of the chat surfaces whose turns are `chat_turns` rows (planning,
//! breakout, canvas, design, supervisor), as this server leases them. Port of
//! `apps/api/src/domain/chat/turn-store.ts`: each step is one statement on the
//! row, so the fence, renewal and expiry hold whichever process wrote last.
//! The TypeScript copy stays for the sources still leased there.

use serde_json::{Map, Value};
use sqlx::{PgConnection, PgExecutor};

use crate::domain::accounts::note_credential_outcome;
use crate::domain::lease_fence::Fence;

/// How long a leased turn lives without a fenced write.
pub const TURN_LEASE_TTL: &str = "60 seconds";

pub type TurnRow = Map<String, Value>;

/// One statement's row as JSON, so the columns read as the TypeScript `Row` did.
async fn row_of<'e>(db: impl PgExecutor<'e>, sql: &str, binds: &[Option<&str>]) -> sqlx::Result<Option<TurnRow>> {
    let wrapped = format!("with x as ({sql}) select to_jsonb(x) from x");
    let mut query = sqlx::query_scalar::<_, Value>(&wrapped);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_optional(db).await?.and_then(|value| match value {
        Value::Object(map) => Some(map),
        _ => None,
    }))
}

/// `claimTurn`: move one queued turn to running for a runtime and bump its
/// epoch. `None` when another dispatcher claimed it first.
pub async fn claim_turn(
    db: impl PgExecutor<'_>,
    turn_id: &str,
    runtime_id: &str,
    lease_id: &str,
    token: Option<&str>,
    progress: Option<&str>,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(&format!(
        "update chat_turns set status = 'running', runtime_id = $2, lease_id = $3, token = $4, epoch = epoch + 1,
                expires_at = now() + interval '{TURN_LEASE_TTL}', started_at = coalesce(started_at, now()),
                progress = coalesce($5, progress), waiting = null
          where id = $1 and status = 'queued' returning epoch::bigint"
    ))
    .bind(turn_id)
    .bind(runtime_id)
    .bind(lease_id)
    .bind(token)
    .bind(progress)
    .fetch_optional(db)
    .await
}

/// `fenceTurn`: the write must come from the runtime, lease and epoch that
/// hold a running, unexpired turn of `surface`. A match renews the lease and
/// answers the row (locked for the caller's transaction); `None` is stale.
pub async fn fence_turn(conn: &mut PgConnection, surface: &str, runtime_id: &str, fence: &Fence<'_>) -> sqlx::Result<Option<TurnRow>> {
    let (Some(run_id), Some(lease_id), Some(epoch)) = (fence.run_id, fence.lease_id, fence.epoch) else { return Ok(None) };
    let epoch = epoch.to_string();
    let turn = row_of(
        &mut *conn,
        "select * from chat_turns where id = $1 and surface = $5 and runtime_id = $2 and lease_id = $3
            and epoch = $4::int and status = 'running' and expires_at > now() for update",
        &[Some(run_id), Some(runtime_id), Some(lease_id), Some(&epoch), Some(surface)],
    )
    .await?;
    if turn.is_some() {
        sqlx::query(&format!("update chat_turns set expires_at = now() + interval '{TURN_LEASE_TTL}' where id = $1"))
            .bind(run_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(turn)
}

/// How a turn ended, with what `finishTurn` records.
pub struct Finish<'a> {
    pub status: &'a str,
    pub error: Option<&'a str>,
    pub summary: Option<&'a str>,
    pub progress: Option<&'a str>,
}

/// `finishTurn`: end a queued or running turn and remember how its account
/// fared. The row only when this call ended it.
pub async fn finish_turn(conn: &mut PgConnection, turn_id: &str, finish: &Finish<'_>) -> sqlx::Result<Option<TurnRow>> {
    let turn = row_of(
        &mut *conn,
        "update chat_turns set status = $2, error = $3, summary = coalesce($4, summary), progress = coalesce($5, progress),
                token = null, expires_at = null, finished_at = now()
          where id = $1 and status in ('queued','running') returning *",
        &[Some(turn_id), Some(finish.status), finish.error, finish.summary, finish.progress],
    )
    .await?;
    if let Some(turn) = &turn {
        let profile_id = turn.get("profile_id").and_then(Value::as_str).filter(|id| !id.is_empty());
        note_credential_outcome(&mut *conn, profile_id, finish.status, finish.error).await?;
    }
    Ok(turn)
}

/// `queuedTurns`: the oldest queued turns of a surface.
pub async fn queued_turns(db: impl PgExecutor<'_>, surface: &str, limit: i64) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("select id from chat_turns where status = 'queued' and surface = $1 order by created_at, id limit $2")
        .bind(surface)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// A running turn as expiry and recovery read it.
pub struct HeldTurn {
    pub id: String,
    pub runtime_id: Option<String>,
    pub chat_id: String,
}

/// `runningTurns`.
pub async fn running_turns(db: impl PgExecutor<'_>, surface: &str) -> sqlx::Result<Vec<HeldTurn>> {
    held(db, "select id, runtime_id, chat_id from chat_turns where status = 'running' and surface = $1", surface).await
}

/// `expiredTurns`.
pub async fn expired_turns(db: impl PgExecutor<'_>, surface: &str) -> sqlx::Result<Vec<HeldTurn>> {
    held(db, "select id, runtime_id, chat_id from chat_turns where status = 'running' and expires_at <= now() and surface = $1", surface).await
}

async fn held(db: impl PgExecutor<'_>, sql: &str, surface: &str) -> sqlx::Result<Vec<HeldTurn>> {
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(sql).bind(surface).fetch_all(db).await?;
    Ok(rows.into_iter().map(|(id, runtime_id, chat_id)| HeldTurn { id, runtime_id, chat_id: chat_id.unwrap_or_default() }).collect())
}

/// The running turns each runtime holds on these surfaces, for dispatch's slots.
pub async fn running_per_runtime(db: impl PgExecutor<'_>, surfaces: &[&str]) -> sqlx::Result<Vec<(String, i64)>> {
    sqlx::query_as(
        "select runtime_id, count(*)::bigint from chat_turns
          where status = 'running' and runtime_id is not null and surface = any($1) group by runtime_id",
    )
    .bind(surfaces)
    .fetch_all(db)
    .await
}

/// The soonest a running turn of these surfaces can run out, if any is held.
pub async fn next_expiry(db: impl PgExecutor<'_>, surfaces: &[&str]) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar("select extract(epoch from min(expires_at) - now())::float8 from chat_turns where status = 'running' and surface = any($1)")
        .bind(surfaces)
        .fetch_one(db)
        .await
}

/// `noteWaiting`: record why a queued turn has not started. True when the
/// reason changed, so the caller tells the chat; the same answer is not news.
pub async fn note_waiting(db: impl PgExecutor<'_>, turn_id: &str, reason: &str) -> sqlx::Result<bool> {
    let changed: Option<String> =
        sqlx::query_scalar("update chat_turns set waiting = $2 where id = $1 and status = 'queued' and waiting is distinct from $2 returning id")
            .bind(turn_id)
            .bind(reason)
            .fetch_optional(db)
            .await?;
    Ok(changed.is_some())
}
