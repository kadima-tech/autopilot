use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::stream::cancel_run as stream_cancel_run;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::attachments::{insert_attachment, prepare_attachments, ImageInput, PreparedAttachment};
use crate::domain::projector::lock_workstream;
use crate::domain::store::append_workstream;
use crate::domain::tasks::{start_continuation, WORKING_RUN_STATUSES};
use crate::domain::worker_hub::WorkerHub;
use crate::stream;

fn image_inputs(attachments: &[Value]) -> Vec<ImageInput> {
    let text = |value: &Value, key: &str| match value.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(other) => js::to_string(Some(other)).unwrap_or_default(),
    };
    attachments
        .iter()
        .map(|attachment| ImageInput { name: text(attachment, "name"), mime_type: text(attachment, "mimeType"), data: text(attachment, "data") })
        .collect()
}

/// Queues the message behind the active run, stops that run for it (`interrupt`), or starts the follow-up run.
#[allow(clippy::too_many_arguments)]
pub async fn message_workstream(
    hub: &WorkerHub,
    workstream_id: &str,
    text: &str,
    attachments: &[Value],
    actor_id: &str,
    interrupt: bool,
    mode: &str,
    annotation: &Map<String, Value>,
) -> Result<Result<Value, String>> {
    let db = hub.db();
    let exists: Option<String> = sqlx::query_scalar("select id from workstreams where id = $1").bind(workstream_id).fetch_optional(db).await?;
    if exists.is_none() {
        return Ok(Err("Unknown workstream".into()));
    }
    let text = js::trim(text).to_string();
    let prepared = match prepare_attachments(&image_inputs(attachments)) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(Err(error)),
    };
    if text.is_empty() && prepared.is_empty() {
        return Ok(Err("Message text or an image is required".into()));
    }
    let refs: Vec<Value> = prepared.iter().map(|attachment| attachment.reference()).collect();
    let message = Message { text: &text, prepared: &prepared, refs: &refs, actor_id, interrupt, mode, annotation };
    let serial = hold_starts(db, workstream_id).await?;
    let answer = record_and_start(hub, workstream_id, &message).await;
    serial.commit().await?;
    answer
}

struct Message<'a> {
    text: &'a str,
    prepared: &'a [PreparedAttachment],
    refs: &'a [Value],
    actor_id: &'a str,
    interrupt: bool,
    mode: &'a str,
    annotation: &'a Map<String, Value>,
}

async fn record_and_start(hub: &WorkerHub, workstream_id: &str, message: &Message<'_>) -> Result<Result<Value, String>> {
    let db = hub.db();
    let Message { text, prepared, refs, actor_id, interrupt, mode, annotation } = *message;
    let data_dir = &hub.run_context().data_dir;
    let latest: Option<(String, String)> = sqlx::query_as("select id, status from runs where workstream_id = $1 order by created_at desc limit 1")
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    let mut tx = db.begin().await?;
    let active = latest.as_ref().filter(|(_, status)| WORKING_RUN_STATUSES.contains(&status.as_str())).map(|(id, _)| id.clone());
    for attachment in prepared {
        insert_attachment(&mut tx, data_dir, attachment, workstream_id, None, None).await?;
    }
    let mut payload = annotation.clone();
    if let Some((run_id, _)) = &latest {
        payload.insert("runId".into(), json!(run_id));
    } else {
        payload.remove("runId");
    }
    payload.insert("text".into(), json!(text));
    payload.insert("attachments".into(), json!(refs));
    append_workstream(&mut tx, workstream_id, &[("user.message", Value::Object(payload))], actor_id).await?;
    tx.commit().await?;

    if let Some(run_id) = active {
        if !interrupt {
            return Ok(Ok(queued(workstream_id, refs.len())));
        }
        stop_for_steering(db, workstream_id, &run_id, actor_id).await?;
        return Ok(Ok(json!({ "interrupted": true, "workstreamId": workstream_id, "runId": run_id, "attachmentCount": refs.len() })));
    }

    let started = match latest {
        None => Some(start_continuation(db, workstream_id, text, actor_id, refs, mode).await?),
        Some(_) => start_queued_held(db, workstream_id, actor_id, mode).await?,
    };
    hub.wake();
    let Some(started) = started else { return Ok(Ok(queued(workstream_id, refs.len()))) };
    Ok(started.map(|mut result| {
        result["attachments"] = json!(refs);
        result["queued"] = json!(false);
        result
    }))
}

fn queued(workstream_id: &str, attachment_count: usize) -> Value {
    json!({
        "queued": true,
        "workstreamId": workstream_id,
        "attachmentCount": attachment_count,
        "note": "Recorded — applies when the current turn ends.",
    })
}

/// Held while a message is recorded and its run started, and while a finished run starts the next one,
/// so no message is recorded between a start reading the queued messages and inserting their run.
async fn hold_starts(db: &PgPool, workstream_id: &str) -> Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut serial = db.begin().await?;
    sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 2))").bind(workstream_id).execute(&mut *serial).await?;
    Ok(serial)
}

/// The messages recorded since the workstream's latest run began start one follow-up run, unless a run is working.
pub(crate) async fn start_queued_messages(db: &PgPool, workstream_id: &str, actor_id: &str, mode: &str) -> Result<Option<Result<Value, String>>> {
    let serial = hold_starts(db, workstream_id).await?;
    let started = start_queued_held(db, workstream_id, actor_id, mode).await;
    serial.commit().await?;
    started
}

async fn start_queued_held(db: &PgPool, workstream_id: &str, actor_id: &str, mode: &str) -> Result<Option<Result<Value, String>>> {
    let latest: Option<(String, String)> = sqlx::query_as("select id, status from runs where workstream_id = $1 order by created_at desc limit 1")
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    let Some((run_id, status)) = latest else { return Ok(None) };
    if WORKING_RUN_STATUSES.contains(&status.as_str()) {
        return Ok(None);
    }
    let since: Option<i64> = sqlx::query_scalar("select min(seq)::bigint from events where run_id = $1").bind(&run_id).fetch_one(db).await?;
    let Some(since) = since.filter(|seq| *seq > 0) else { return Ok(None) };
    let pending: Vec<Value> =
        sqlx::query_scalar("select payload from events where workstream_id = $1 and type = 'user.message' and seq >= $2 order by seq asc").bind(workstream_id).bind(since).fetch_all(db).await?;
    let mut texts = Vec::new();
    let mut attachments: Vec<(String, Value)> = Vec::new();
    for payload in pending.iter().map(stored_json) {
        let text = js::trim(&js::to_string(payload.get("text").filter(|text| !text.is_null())).unwrap_or_default()).to_string();
        if !text.is_empty() {
            texts.push(text);
        }
        for attachment in payload.get("attachments").and_then(Value::as_array).into_iter().flatten() {
            let Some(id) = attachment.get("id").filter(|id| js::truthy(Some(id))).and_then(|id| js::to_string(Some(id))) else { continue };
            let field = |key: &str, fallback: &str| js::to_string(attachment.get(key).filter(|value| !value.is_null())).unwrap_or_else(|| fallback.into());
            let reference = json!({
                "id": id,
                "name": field("name", "image"),
                "mimeType": field("mimeType", "image/png"),
                "size": js::to_number(attachment.get("size").filter(|size| !size.is_null()).or(Some(&json!(0)))),
            });
            match attachments.iter_mut().find(|(seen, _)| *seen == id) {
                Some(entry) => entry.1 = reference,
                None => attachments.push((id, reference)),
            }
        }
    }
    let text = texts.join("\n\n");
    if text.is_empty() && attachments.is_empty() {
        return Ok(None);
    }
    let attachments: Vec<Value> = attachments.into_iter().map(|(_, reference)| reference).collect();
    Ok(Some(start_continuation(db, workstream_id, &text, actor_id, &attachments, mode).await?))
}

/// The `run_steering_interrupts` row is the flag; the completion records the cancellation, so only the stop request is recorded here.
pub async fn stop_for_steering(db: &PgPool, workstream_id: &str, run_id: &str, actor_id: &str) -> Result<()> {
    sqlx::query("insert into run_steering_interrupts (run_id) values ($1) on conflict do nothing").bind(run_id).execute(db).await?;
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, workstream_id).await?;
    stream::publish(&mut tx, &stream_cancel_run(run_id)).await?;
    let stopping: Option<String> =
        sqlx::query_scalar("update runs set finished_at = now() where id = $1 and status not in ('completed','failed','cancelled') returning id")
            .bind(run_id)
            .fetch_optional(&mut *tx)
            .await?;
    if stopping.is_some() {
        append_workstream(&mut tx, workstream_id, &[("run.stop.requested", json!({ "runId": run_id }))], actor_id).await?;
    }
    tx.commit().await?;
    Ok(())
}
