//! The event log, for the chats this server writes to. Port of
//! `EventStore.appendChat` in `apps/api/src/domain/store.ts`, for every
//! surface but workstreams: a workstream row also updates the workstream's
//! projection, which is still the TypeScript API's.

use anyhow::{bail, Result};
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::events::cap_event_payload;
use autopilot_contracts::stream::chat_pointer;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use crate::stream::publish;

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
