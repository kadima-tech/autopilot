//! A message to a workstream's agent: port of `messageWorkstream`,
//! `stopForSteering` and `interruptWorkstreamRun` in
//! `apps/api/src/domain/commands.ts`, which the workstream chat handler
//! (`handlers/workstream.ts`) and an agent thread's question call. Runs with
//! `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`; the chat
//! engine's side of the workstream chat is `chat_engine.rs`.

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::stream::cancel_run as stream_cancel_run;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::domain::attachments::{insert_attachment, prepare_attachments, ImageInput};
use crate::domain::projector::lock_workstream;
use crate::domain::store::append_workstream;
use crate::domain::tasks::start_continuation;
use crate::domain::worker_hub::WorkerHub;
use crate::stream;

const ACTIVE: &[&str] = &["pending_approval", "queued", "leased", "running"];

/// The images a message carries as a client sent them (`prepareAttachments`' input).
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

/// `messageWorkstream`: record the message, then queue it behind the active
/// run, stop that run for it (`interrupt`), or start the follow-up run.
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
    let latest: Option<(String, String)> = sqlx::query_as("select id, status from runs where workstream_id = $1 order by created_at desc limit 1")
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    let active = latest.as_ref().filter(|(_, status)| ACTIVE.contains(&status.as_str())).map(|(id, _)| id.clone());

    let data_dir = &hub.run_context().ok_or_else(|| anyhow::anyhow!("The workstream runs are not this server's"))?.data_dir;
    let mut tx = db.begin().await?;
    for attachment in &prepared {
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
            return Ok(Ok(json!({
                "queued": true,
                "workstreamId": workstream_id,
                "attachmentCount": refs.len(),
                "note": "Recorded — applies when the current turn ends.",
            })));
        }
        stop_for_steering(db, workstream_id, &run_id, actor_id).await?;
        return Ok(Ok(json!({ "interrupted": true, "workstreamId": workstream_id, "runId": run_id, "attachmentCount": refs.len() })));
    }

    let started = start_continuation(db, workstream_id, &text, actor_id, &refs, mode).await?;
    hub.wake();
    Ok(started.map(|mut result| {
        result["attachments"] = json!(refs);
        result["queued"] = json!(false);
        result
    }))
}

/// `stopForSteering`: stop a run for a steering message and keep the work it
/// produced. The flag is the `run_steering_interrupts` row, which the
/// worker's `keepWork` and the completion read; the completion records the
/// cancellation, so only the stop request is recorded here.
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
