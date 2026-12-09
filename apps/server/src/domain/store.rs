//! The event log. Port of `EventStore.append` (with its projection),
//! `appendChat`, `forWorkstreamPage`, `readChat` and the stream's readers in
//! `apps/plugin-host/src/domain/store.ts`.
//! Every row is announced through the stream bridge in the transaction that
//! stored it; the TypeScript API reads it back and publishes what its own bus
//! would have.

use anyhow::{anyhow, Result};
use autopilot_contracts::chat::{continues_streamed_message, ChatEventRow, ChatSurface};
use autopilot_contracts::events::{cap_event_payload, cap_stored_event, event_payload_schema, StoredEvent};
use autopilot_contracts::stream::{self, chat_pointer, event_pointer, workstream_pointer};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso;
use crate::domain::projector::refresh_workstream;
use crate::domain::signals;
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
        // A delivery record may be written inside the caller's transaction while plugin handlers write the same workstream.
        "agent.message" | "agent.image" | "tool.call" | "user.message" | "workflow.delivered" => false,
        "run.progress" => payload.get("step").is_some_and(Value::is_number) || payload.get("total").is_some_and(Value::is_number),
        _ => true,
    }
}

/// Append events to a workstream in `tx`'s transaction, under the workstream's
/// lock when one projects, refresh its projection, and announce the rows and
/// the refresh. Their `seq`s.
pub async fn append_workstream(tx: &mut PgConnection, workstream_id: &str, inputs: &[(&str, Value)], actor_id: &str) -> Result<Vec<i64>> {
    let dated: Vec<(&str, Value, Option<String>)> = inputs.iter().map(|(kind, payload)| (*kind, payload.clone(), None)).collect();
    append_workstream_at(tx, workstream_id, &dated, actor_id).await
}

/// As [`append_workstream`], each event stored at its own time when it has
/// one (imported history keeps when it happened).
pub async fn append_workstream_at(tx: &mut PgConnection, workstream_id: &str, inputs: &[(&str, Value, Option<String>)], actor_id: &str) -> Result<Vec<i64>> {
    let events = inputs
        .iter()
        .map(|(kind, payload, created_at)| Ok((*kind, bounded_payload(kind, payload)?, created_at.as_deref())))
        .collect::<Result<Vec<_>>>()?;
    let projects = events.iter().any(|(kind, payload, _)| affects_projection(kind, payload));
    if projects {
        crate::domain::projector::lock_workstream(tx, workstream_id).await?;
    }
    // A forge reading that first says merged or closed is a user action: signal it.
    if events.iter().any(|(kind, ..)| *kind == "change.observed") {
        let mut before: Option<Value> = sqlx::query_scalar::<_, Option<Value>>("select pr_status from workstreams where id = $1")
            .bind(workstream_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten()
            .map(|stored| crate::db::stored_json(&stored));
        for (kind, payload, _) in &events {
            if *kind != "change.observed" {
                continue;
            }
            let after = payload.get("status").filter(|status| status.is_object()).cloned();
            if let Some(signal) = signals::change_signal(before.as_ref(), after.as_ref()) {
                let change = after.clone().unwrap_or(Value::Null);
                let signal = signals::Signal {
                    kind: signal,
                    project_id: None,
                    workstream_id: Some(workstream_id.to_string()),
                    task_id: None,
                    payload: json!({ "change": change }),
                    actor_id: actor_id.to_string(),
                };
                signals::record(tx, &signal).await?;
            }
            before = after;
        }
    }
    let mut seqs = Vec::with_capacity(events.len());
    for (kind, payload, created_at) in &events {
        let run_id = payload.get("runId").and_then(Value::as_str);
        let seq: i64 = sqlx::query_scalar(
            "insert into events (workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
             values ($1, $2, $3, $4::jsonb, $5, coalesce($6::timestamptz, now()), 'workstream', $1, $2)
             returning seq",
        )
        .bind(workstream_id)
        .bind(run_id)
        .bind(kind)
        .bind(Value::Object(payload.clone()))
        .bind(actor_id)
        .bind(created_at)
        .fetch_one(&mut *tx)
        .await?;
        seqs.push(seq);
    }
    if projects {
        if let Some(seq) = refresh_workstream(tx, workstream_id).await? {
            seqs.push(seq);
        }
    }
    for seq in &seqs {
        publish(tx, &event_pointer(*seq)).await?;
    }
    if projects {
        publish(tx, &workstream_pointer(workstream_id)).await?;
    }
    Ok(seqs)
}

/// A streamed `agent.message` continuing its turn's open one, rewritten in
/// place and announced again; `None` when it is a message of its own.
///
/// A streaming harness (Grok) sends the text so far with `partial: true` as
/// it grows. When `payload` continues the turn's newest `agent.message`
/// (`continues_streamed_message`), that row takes the new payload, so every
/// chat shows one row that grows and history holds the text once. A
/// full-message harness (Codex, Claude Code) never marks a message partial.
async fn revise_streamed_message(tx: &mut PgConnection, surface: ChatSurface, chat_id: &str, turn_id: &str, payload: &Map<String, Value>) -> Result<Option<i64>> {
    const KIND: &str = "agent.message";
    let open = sqlx::query(
        "select seq, payload from events
          where chat_surface = $1 and chat_id = $2 and turn_id = $3 and type = 'agent.message'
          order by seq desc limit 1",
    )
    .bind(surface.as_str())
    .bind(chat_id)
    .bind(turn_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(open) = open else { return Ok(None) };
    let previous: Value = open.try_get("payload")?;
    let text = payload.get("text").and_then(Value::as_str).unwrap_or("");
    if !previous.as_object().is_some_and(|previous| continues_streamed_message(previous, text)) {
        return Ok(None);
    }
    let seq: i64 = open.try_get("seq")?;
    let (stored, pointer) = if surface == ChatSurface::Workstream {
        let mut payload = payload.clone();
        payload.insert("runId".into(), json!(turn_id));
        (bounded_payload(KIND, &Value::Object(payload))?, event_pointer(seq))
    } else {
        (cap_event_payload(KIND, payload), chat_pointer(seq))
    };
    sqlx::query("update events set payload = $2::jsonb where seq = $1").bind(seq).bind(Value::Object(stored)).execute(&mut *tx).await?;
    publish(tx, &pointer).await?;
    Ok(Some(seq))
}

/// Archive every workstream the projector judges finished but the live list
/// still shows: done, cancelled or failed work, a closed change request, and
/// a change request the forge reports merged whose mirror never caught up.
/// Run at boot; what someone restored after it finished stays.
pub async fn archive_finished_workstreams(pool: &PgPool) -> Result<u32> {
    let ids: Vec<String> = sqlx::query_scalar(
        "select id from workstreams
          where archived = false
            and (
              status in ('done', 'cancelled', 'failed')
              or coalesce(pr_status->>'merged', 'false') = 'true'
              or lower(coalesce(pr_status->>'state', '')) in ('closed', 'locked', 'merged')
            )",
    )
    .fetch_all(pool)
    .await?;
    let mut archived = 0u32;
    for id in ids {
        match archive_if_finished(pool, &id).await {
            Ok(true) => archived += 1,
            Ok(false) => {}
            Err(err) => eprintln!("[server] could not archive finished workstream {id}: {err:#}"),
        }
    }
    Ok(archived)
}

/// Archive `id` when the projector judges it finished; whether this did.
pub async fn archive_if_finished(pool: &PgPool, id: &str) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let Some(seq) = refresh_workstream(&mut tx, id).await? else {
        tx.rollback().await?;
        return Ok(false);
    };
    publish(&mut tx, &event_pointer(seq)).await?;
    publish(&mut tx, &workstream_pointer(id)).await?;
    tx.commit().await?;
    Ok(true)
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
/// and the announcement commit together or not at all. A streamed
/// `agent.message` grows in its turn's open row instead
/// (`revise_streamed_message`). Its `seq`.
pub async fn append_chat(
    tx: &mut PgConnection,
    surface: ChatSurface,
    chat_id: &str,
    turn_id: Option<&str>,
    kind: &str,
    payload: &Map<String, Value>,
    actor_id: &str,
) -> Result<i64> {
    if let (Some(turn_id), "agent.message") = (turn_id, kind) {
        if let Some(seq) = revise_streamed_message(tx, surface, chat_id, turn_id, payload).await? {
            return Ok(seq);
        }
    }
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

const EVENT_COLUMNS: &str = "seq, workstream_id, run_id, type, payload, actor_id, created_at";
const CHAT_COLUMNS: &str = "seq, chat_surface, chat_id, turn_id, type, payload, actor_id, created_at";

/// A row of a chat other than a workstream, as a `ChatStoredEvent` (`mapChatRow`).
fn chat_stored_event(row: &PgRow) -> sqlx::Result<Value> {
    let kind: String = row.try_get("type")?;
    let payload = match row.try_get::<Option<Value>, _>("payload")? {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    Ok(json!({
        "seq": row.try_get::<i64, _>("seq")?,
        "surface": row.try_get::<Option<String>, _>("chat_surface")?,
        "chatId": row.try_get::<Option<String>, _>("chat_id")?,
        "turnId": row.try_get::<Option<String>, _>("turn_id")?,
        "type": kind,
        "payload": cap_event_payload(&kind, &payload),
        "actorId": row.try_get::<Option<String>, _>("actor_id")?,
        "createdAt": iso(row.try_get("created_at")?),
    }))
}

fn chat_row(row: &PgRow) -> sqlx::Result<ChatEventRow> {
    let kind: String = row.try_get("type")?;
    let payload = match row.try_get::<Option<Value>, _>("payload")? {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    Ok(ChatEventRow {
        seq: row.try_get("seq")?,
        payload: cap_event_payload(&kind, &payload),
        kind,
        created_at: iso(row.try_get("created_at")?),
        turn_id: row.try_get("turn_id")?,
    })
}

/// One page of a chat, oldest first, ending just before `before` (or at the
/// newest), and whether older rows remain (`readChat`). With `align`, a page
/// whose oldest row is one of those activity types grows back to the start
/// of its burst, so one burst is never split across pages.
pub async fn read_chat(
    db: &PgPool,
    surface: ChatSurface,
    chat_id: &str,
    before: Option<i64>,
    limit: i64,
    align: &[&str],
) -> sqlx::Result<(Vec<ChatEventRow>, bool)> {
    let limit = limit.clamp(1, 2000);
    let rows = sqlx::query(&format!(
        "select {CHAT_COLUMNS} from events
          where chat_surface = $1 and chat_id = $2 and ($3::bigint is null or seq < $3)
          order by seq desc limit $4"
    ))
    .bind(surface.as_str())
    .bind(chat_id)
    .bind(before)
    .bind(limit + 1)
    .fetch_all(db)
    .await?;
    let mut has_more = rows.len() as i64 > limit;
    let mut page = rows.iter().take(limit as usize).map(chat_row).collect::<sqlx::Result<Vec<_>>>()?;
    page.reverse();
    if let Some(oldest) = page.first().filter(|row| align.contains(&row.kind.as_str())) {
        let (mut burst, older) = activity_burst_start(db, surface, chat_id, oldest.seq, align).await?;
        burst.append(&mut page);
        page = burst;
        has_more = older;
    }
    Ok((page, has_more))
}

/// The rows of the activity burst that ends just before `before`, oldest
/// first, and whether a row older than the burst remains.
async fn activity_burst_start(
    db: &PgPool,
    surface: ChatSurface,
    chat_id: &str,
    before: i64,
    activity: &[&str],
) -> sqlx::Result<(Vec<ChatEventRow>, bool)> {
    const CHUNK: usize = 500;
    let mut events = Vec::new();
    let mut cursor = before;
    loop {
        let rows = sqlx::query(&format!(
            "select {CHAT_COLUMNS} from events where chat_surface = $1 and chat_id = $2 and seq < $3 order by seq desc limit $4"
        ))
        .bind(surface.as_str())
        .bind(chat_id)
        .bind(cursor)
        .bind(CHUNK as i64 + 1)
        .fetch_all(db)
        .await?
        .iter()
        .map(chat_row)
        .collect::<sqlx::Result<Vec<_>>>()?;
        let burst = rows.iter().take_while(|row| activity.contains(&row.kind.as_str())).count();
        if burst < rows.len() {
            events.extend(rows.into_iter().take(burst));
            events.reverse();
            return Ok((events, true));
        }
        let last = rows.last().map(|row| row.seq);
        let ended = rows.len() <= CHUNK;
        events.extend(rows);
        match last {
            Some(seq) if !ended => cursor = seq,
            _ => {
                events.reverse();
                return Ok((events, false));
            }
        }
    }
}

/// A stored workstream row as `/api/stream` sends it; `None` when `seq` is no workstream row.
pub async fn event_message_at(db: &PgPool, seq: i64) -> sqlx::Result<Option<Value>> {
    let row = sqlx::query(&format!(
        "select {EVENT_COLUMNS} from events where seq = $1 and workstream_id is not null and (chat_surface is null or chat_surface = 'workstream')"
    ))
    .bind(seq)
    .fetch_optional(db)
    .await?;
    row.as_ref().map(|row| stored_event(row).map(|event| stream::event_message(&event))).transpose()
}

/// A stored row of another chat as `/api/stream` sends it; `None` when `seq` is none.
pub async fn chat_message_at(db: &PgPool, seq: i64) -> sqlx::Result<Option<Value>> {
    let row = sqlx::query(&format!(
        "select {CHAT_COLUMNS} from events where seq = $1 and chat_surface is not null and chat_surface <> 'workstream'"
    ))
    .bind(seq)
    .fetch_optional(db)
    .await?;
    row.as_ref().map(|row| chat_stored_event(row).map(stream::chat_message)).transpose()
}

/// Every row after `cursor`, oldest first and at most `limit`, with its seq,
/// as the stream replays them (`replaySince`): workstream rows as `kind:
/// "event"`, the other chats' as `kind: "chat"`.
pub async fn replay_since(db: &PgPool, cursor: i64, limit: i64) -> sqlx::Result<Vec<(i64, Value)>> {
    let rows = sqlx::query(&format!(
        "select {EVENT_COLUMNS}, chat_surface, chat_id, turn_id from events where seq > $1 order by seq asc limit $2"
    ))
    .bind(cursor)
    .bind(limit)
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            let seq: i64 = row.try_get("seq")?;
            let surface: Option<String> = row.try_get("chat_surface")?;
            let message = if surface.as_deref().is_none_or(|surface| surface == "workstream") {
                stream::event_message(&stored_event(row)?)
            } else {
                stream::chat_message(chat_stored_event(row)?)
            };
            Ok((seq, message))
        })
        .collect()
}
