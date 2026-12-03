//! The stored turns of the chats whose turns live in `chat_turns` (planning,
//! breakout, canvas, design, supervisor): claim, fence, finish and the reads
//! of the active and latest turn. Port of `apps/api/src/domain/chat/turn-store.ts`.
//!
//! A turn's lease is its row: the fence, renewal and expiry are single
//! statements, so either process may write it and the row decides every race.

use serde_json::{Map, Value};
use sqlx::PgPool;

/// How long a leased turn holds its chat without a heartbeat.
pub const TURN_LEASE_TTL: &str = "60 seconds";

/// Statuses during which a turn holds its chat.
pub const ACTIVE_TURN_STATUSES: &[&str] = &["queued", "leased", "running", "pending_approval"];

pub type Row = Map<String, Value>;

fn object(value: Option<Value>) -> Option<Row> {
    match value? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// `String(row[key])` for a present, non-null column.
pub fn text(row: &Row, key: &str) -> Option<String> {
    match row.get(key)? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// A present, non-empty id column.
pub fn id(row: &Row, key: &str) -> Option<String> {
    text(row, key).filter(|value| !value.is_empty())
}

/// The first row `sql` (one text parameter) returns, as JSON keyed by column.
pub async fn row_of(db: &PgPool, sql: &str, bind: &str) -> sqlx::Result<Option<Row>> {
    let value: Option<Value> = sqlx::query_scalar(&format!("select to_jsonb(x) from ({sql}) x")).bind(bind).fetch_optional(db).await?;
    Ok(object(value))
}

/// Queued turns of these surfaces, oldest first (`queuedTurns`).
pub async fn queued_turns(db: &PgPool, surfaces: &[&str], limit: i64) -> sqlx::Result<Vec<Row>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "select to_jsonb(t) from chat_turns t where status = 'queued' and surface = any($1::text[]) order by created_at, id limit $2",
    )
    .bind(surfaces)
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().filter_map(|row| object(Some(row))).collect())
}

/// Move one queued turn to running for a runtime and bump its epoch; `None`
/// when another dispatcher claimed it first (`claimTurn`).
pub async fn claim_turn(db: &PgPool, turn_id: &str, runtime_id: &str, lease_id: &str, token: Option<&str>, progress: Option<&str>) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(&format!(
        "update chat_turns set status = 'running', runtime_id = $2, lease_id = $3, token = $4, epoch = epoch + 1,
                expires_at = now() + interval '{TURN_LEASE_TTL}', started_at = coalesce(started_at, now()),
                progress = coalesce($5, progress), waiting = null
          where id = $1 and status = 'queued' returning epoch"
    ))
    .bind(turn_id)
    .bind(runtime_id)
    .bind(lease_id)
    .bind(token)
    .bind(progress)
    .fetch_optional(db)
    .await
}

/// The fence for every stored turn (`fenceTurn`): the write must come from
/// the runtime, lease and epoch that hold a running, unexpired turn. A match
/// renews the lease and answers the row; anything else is `None` and writes nothing.
pub async fn fence_turn(db: &PgPool, surfaces: &[&str], runtime_id: &str, run_id: &str, lease_id: &str, epoch: i64) -> sqlx::Result<Option<Row>> {
    let row: Option<Value> = sqlx::query_scalar(
        "select to_jsonb(t) from chat_turns t where id = $1 and surface = any($5::text[]) and runtime_id = $2 and lease_id = $3
            and epoch = $4 and status = 'running' and expires_at > now()",
    )
    .bind(run_id)
    .bind(runtime_id)
    .bind(lease_id)
    .bind(epoch)
    .bind(surfaces)
    .fetch_optional(db)
    .await?;
    let Some(turn) = object(row) else { return Ok(None) };
    sqlx::query(&format!("update chat_turns set expires_at = now() + interval '{TURN_LEASE_TTL}' where id = $1")).bind(run_id).execute(db).await?;
    Ok(Some(turn))
}

/// End a queued or running turn and remember how its account fared
/// (`finishTurn`). The row only when this call ended it.
pub async fn finish_turn(db: &PgPool, turn_id: &str, status: &str, error: Option<&str>, summary: Option<&str>) -> sqlx::Result<Option<Row>> {
    let row: Option<Value> = sqlx::query_scalar(
        "with ended as (
           update chat_turns set status = $2, error = $3, summary = coalesce($4, summary),
                  token = null, expires_at = null, finished_at = now()
            where id = $1 and status in ('queued','running') returning *)
         select to_jsonb(ended) from ended",
    )
    .bind(turn_id)
    .bind(status)
    .bind(error)
    .bind(summary)
    .fetch_optional(db)
    .await?;
    let Some(turn) = object(row) else { return Ok(None) };
    crate::domain::accounts::note_credential_outcome(db, id(&turn, "profile_id").as_deref(), status, error).await?;
    Ok(Some(turn))
}

/// Turns of these surfaces whose lease ran out (`expiredTurns`).
pub async fn expired_turns(db: &PgPool, surfaces: &[&str]) -> sqlx::Result<Vec<(String, Option<String>, String, String)>> {
    sqlx::query_as(
        "select id, runtime_id, surface, chat_id from chat_turns
          where status = 'running' and expires_at <= now() and surface = any($1::text[])",
    )
    .bind(surfaces)
    .fetch_all(db)
    .await
}

/// Turns of these surfaces running now (`runningTurns`).
pub async fn running_turns(db: &PgPool, surfaces: &[&str]) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("select id from chat_turns where status = 'running' and surface = any($1::text[])").bind(surfaces).fetch_all(db).await
}

/// Seconds until the next lease of these surfaces runs out, if any is held.
pub async fn next_expiry(db: &PgPool, surfaces: &[&str]) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar(
        "select extract(epoch from min(expires_at) - now())::float8 from chat_turns where status = 'running' and surface = any($1::text[])",
    )
    .bind(surfaces)
    .fetch_one(db)
    .await
}

/// The running turns each runtime holds on these surfaces: their dispatch slots.
pub async fn running_by_runtime(db: &PgPool, surfaces: &[&str], runtime_ids: &[&str]) -> sqlx::Result<Vec<(String, i64)>> {
    sqlx::query_as(
        "select runtime_id, count(*)::bigint from chat_turns
          where status = 'running' and surface = any($1::text[]) and runtime_id = any($2::text[]) group by runtime_id",
    )
    .bind(surfaces)
    .bind(runtime_ids)
    .fetch_all(db)
    .await
}

/// The newest turn of a chat on any surface, workstream runs included (`latestTurn`).
pub async fn latest_turn(db: &PgPool, surface: &str, chat_id: &str) -> sqlx::Result<Option<Row>> {
    let row: Option<Value> = sqlx::query_scalar(
        "select to_jsonb(t) from chat_turns_all t where surface = $1 and chat_id = $2 order by created_at desc, id desc limit 1",
    )
    .bind(surface)
    .bind(chat_id)
    .fetch_optional(db)
    .await?;
    Ok(object(row))
}

/// The turn holding a chat now, if any (`activeTurn`).
pub async fn active_turn(db: &PgPool, surface: &str, chat_id: &str) -> sqlx::Result<Option<Row>> {
    let row: Option<Value> = sqlx::query_scalar(
        "select to_jsonb(t) from chat_turns_all t where surface = $1 and chat_id = $2 and status = any($3::text[])
          order by created_at desc, id desc limit 1",
    )
    .bind(surface)
    .bind(chat_id)
    .bind(ACTIVE_TURN_STATUSES)
    .fetch_optional(db)
    .await?;
    Ok(object(row))
}

/// Record why a queued turn has not started; true when the reason changed,
/// so the caller tells the chat's clients only then (`noteWaiting`).
pub async fn note_waiting(db: &PgPool, turn_id: &str, reason: &str) -> sqlx::Result<bool> {
    let changed: Option<String> = sqlx::query_scalar(
        "update chat_turns set waiting = $2 where id = $1 and status = 'queued' and waiting is distinct from $2 returning id",
    )
    .bind(turn_id)
    .bind(reason)
    .fetch_optional(db)
    .await?;
    Ok(changed.is_some())
}
