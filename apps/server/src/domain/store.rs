//! The event log. Port of `EventStore.appendChat` in
//! `apps/api/src/domain/store.ts`, for every surface but workstreams (a
//! workstream row also updates the workstream's projection, which is still
//! the TypeScript API's), and of `forWorkstreamPage`.

use anyhow::{bail, Result};
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::events::{cap_event_payload, cap_stored_event, StoredEvent};
use autopilot_contracts::stream::chat_pointer;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso;
use crate::stream::publish;

fn stored_event(row: &PgRow) -> sqlx::Result<StoredEvent> {
    let payload: Value = row.try_get("payload")?;
    Ok(cap_stored_event(&StoredEvent {
        seq: row.try_get::<i64, _>("seq")? as f64,
        workstream_id: row.try_get("workstream_id")?,
        run_id: row.try_get("run_id")?,
        kind: row.try_get("type")?,
        payload: match payload {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        actor_id: row.try_get("actor_id")?,
        created_at: iso(row.try_get("created_at")?),
    }))
}

/// One page of a workstream's events, oldest first, ending just before
/// `before` (or at the newest), as `{ events, hasMore }`.
pub async fn workstream_page(db: &PgPool, workstream_id: &str, before: Option<i64>, limit: i64) -> sqlx::Result<Value> {
    let limit = limit.clamp(1, 2000);
    let rows = sqlx::query(
        "select seq, workstream_id, run_id, type, payload, actor_id, created_at
           from events where workstream_id = $1 and ($2::bigint is null or seq < $2) order by seq desc limit $3",
    )
    .bind(workstream_id)
    .bind(before)
    .bind(limit + 1)
    .fetch_all(db)
    .await?;
    let has_more = rows.len() as i64 > limit;
    let mut events = rows.iter().take(limit as usize).map(stored_event).collect::<sqlx::Result<Vec<_>>>()?;
    events.reverse();
    Ok(json!({ "events": events, "hasMore": has_more }))
}

/// Store one row in a chat and announce it, in `tx`'s transaction: the row
/// and the announcement commit together or not at all. Its `seq`.
pub async fn append_chat(
    tx: &mut PgConnection,
    surface: ChatSurface,
    chat_id: &str,
    turn_id: Option<&str>,
    kind: &str,
    payload: &Map<String, Value>,
    actor_id: &str,
) -> Result<i64> {
    if surface == ChatSurface::Workstream {
        bail!("a workstream row is appended with its projection, which the TypeScript API still owns");
    }
    let seq: i64 = sqlx::query_scalar(
        "insert into events (workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
         values (null, null, $1, $2::jsonb, $3, now(), $4, $5, $6)
         returning seq",
    )
    .bind(kind)
    .bind(Value::Object(cap_event_payload(kind, payload)))
    .bind(actor_id)
    .bind(surface.as_str())
    .bind(chat_id)
    .bind(turn_id)
    .fetch_one(&mut *tx)
    .await?;
    publish(tx, &chat_pointer(seq)).await?;
    Ok(seq)
}
