//! The event log. Port of `EventStore.append` (with its projection),
//! `appendChat` and `forWorkstreamPage` in `apps/api/src/domain/store.ts`.
//! Every row is announced through the stream bridge in the transaction that
//! stored it; the TypeScript API reads it back and publishes what its own bus
//! would have.

use anyhow::{anyhow, Result};
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::events::{cap_event_payload, cap_stored_event, event_payload_schema, StoredEvent};
use autopilot_contracts::stream::{chat_pointer, event_pointer, workstream_pointer};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso;
use crate::domain::projector::refresh_workstream;
use crate::stream::publish;

/// `boundedEvent`: an event parsed by its type's schema, then capped.
fn bounded_payload(kind: &str, payload: &Value) -> Result<Map<String, Value>> {
    let schema = event_payload_schema(kind).ok_or_else(|| anyhow!("Unknown event type: {kind}"))?;
    let input = if payload.is_null() { Value::Object(Map::new()) } else { payload.clone() };
    let parsed = schema.parse(&input).map_err(|err| anyhow!("{}", err.message()))?;
    Ok(cap_event_payload(kind, parsed.as_object().unwrap_or(&Map::new())))
}

/// Whether an event can change the projection: agent output and step-less progress cannot.
fn affects_projection(kind: &str, payload: &Map<String, Value>) -> bool {
    match kind {
        "agent.message" | "agent.image" | "tool.call" | "user.message" => false,
        "run.progress" => payload.get("step").is_some_and(Value::is_number) || payload.get("total").is_some_and(Value::is_number),
        _ => true,
    }
}

/// Append events to a workstream in `tx`'s transaction, under the workstream's
/// lock when one projects, refresh its projection, and announce the rows and
/// the refresh. Their `seq`s.
pub async fn append_workstream(tx: &mut PgConnection, workstream_id: &str, inputs: &[(&str, Value)], actor_id: &str) -> Result<Vec<i64>> {
    let events = inputs.iter().map(|(kind, payload)| Ok((*kind, bounded_payload(kind, payload)?))).collect::<Result<Vec<_>>>()?;
    let projects = events.iter().any(|(kind, payload)| affects_projection(kind, payload));
    if projects {
        crate::domain::projector::lock_workstream(tx, workstream_id).await?;
    }
    let mut seqs = Vec::with_capacity(events.len());
    for (kind, payload) in &events {
        let run_id = payload.get("runId").and_then(Value::as_str);
        let seq: i64 = sqlx::query_scalar(
            "insert into events (workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
             values ($1, $2, $3, $4::jsonb, $5, now(), 'workstream', $1, $2)
             returning seq",
        )
        .bind(workstream_id)
        .bind(run_id)
        .bind(kind)
        .bind(Value::Object(payload.clone()))
        .bind(actor_id)
        .fetch_one(&mut *tx)
        .await?;
        seqs.push(seq);
    }
    if projects {
        refresh_workstream(tx, workstream_id).await?;
    }
    for seq in &seqs {
        publish(tx, &event_pointer(*seq)).await?;
    }
    if projects {
        publish(tx, &workstream_pointer(workstream_id)).await?;
    }
    Ok(seqs)
}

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
        let mut payload = payload.clone();
        if let Some(turn_id) = turn_id {
            payload.insert("runId".into(), json!(turn_id));
        }
        let seqs = append_workstream(tx, chat_id, &[(kind, Value::Object(payload))], actor_id).await?;
        return Ok(seqs[0]);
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
