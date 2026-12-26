use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::stream::cancel_run as stream_cancel_run;
use serde_json::{json, Map, Value};
use sqlx::PgConnection;

use crate::domain::agent_threads::QUESTION_RUN_MODE;
use crate::domain::attachments::{insert_attachment, prepare_attachments, ImageInput};
use crate::domain::{owed_messages, review_handoffs, signals};
use crate::domain::projector::lock_workstream;
use crate::domain::store::append_workstream;
use crate::domain::tasks::prepare_continuation;
use crate::domain::worker_hub::WorkerHub;
use crate::plugins::review::REVIEW_ACTOR;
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

pub struct Message<'a> {
    pub workstream_id: &'a str,
    pub text: &'a str,
    pub attachments: &'a [Value],
    pub actor_id: &'a str,
    /// Stops the run that works now, so the message is next.
    pub interrupt: bool,
    /// How the run it starts works.
    pub mode: &'a str,
    pub annotation: Map<String, Value>,
    /// The queued chat message this is, which is delivered with it.
    pub pending_id: Option<&'a str>,
}

/// Records the message and starts the next run with it. While another run works, or earlier messages wait, it waits too;
/// only a question waits with whoever asked it, and is not recorded.
pub async fn message_workstream(hub: &WorkerHub, message: Message<'_>) -> Result<Result<Value, String>> {
    let db = hub.db();
    let Message { workstream_id, actor_id, .. } = message;
    let exists: Option<String> = sqlx::query_scalar("select id from workstreams where id = $1").bind(workstream_id).fetch_optional(db).await?;
    if exists.is_none() {
        return Ok(Err("Unknown workstream".into()));
    }
    let text = js::trim(message.text).to_string();
    let prepared = match prepare_attachments(&image_inputs(message.attachments)) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(Err(error)),
    };
    if text.is_empty() && prepared.is_empty() {
        return Ok(Err("Message text or an image is required".into()));
    }
    let refs: Vec<Value> = prepared.iter().map(|attachment| attachment.reference()).collect();
    let data_dir = &hub.run_context().data_dir;
    loop {
        let clear = owed_messages::ahead(&mut *db.acquire().await?, workstream_id).await?.is_clear();
        let next = if clear { Some(prepare_continuation(db, workstream_id, &text, refs.len(), message.mode).await?) } else { None };
        if let (Some(Err(error)), Some(_)) = (&next, message.pending_id) {
            return Ok(Err(error.clone()));
        }
        let mut tx = db.begin().await?;
        for attachment in &prepared {
            insert_attachment(&mut tx, data_dir, attachment, workstream_id, None, None).await?;
        }
        lock_workstream(&mut tx, workstream_id).await?;
        let ahead = owed_messages::ahead(&mut tx, workstream_id).await?;
        let outdated = matches!(&next, Some(Ok(next)) if next.after != ahead.latest);
        if ahead.is_clear() != clear || outdated {
            tx.rollback().await?;
            continue;
        }
        if !clear && message.mode == QUESTION_RUN_MODE {
            return Ok(Ok(json!({ "busy": true })));
        }
        let mut payload = message.annotation.clone();
        payload.remove("runId");
        if let Some(run_id) = &ahead.latest {
            payload.insert("runId".into(), json!(run_id));
        }
        payload.insert("text".into(), json!(text));
        payload.insert("attachments".into(), json!(refs));
        let seqs = append_workstream(&mut tx, workstream_id, &[("user.message", Value::Object(payload))], actor_id).await?;
        if let Some(pending_id) = message.pending_id {
            sqlx::query("update chat_pending_messages set status = 'delivered', delivered_at = now(), updated_at = now() where id = $1").bind(pending_id).execute(&mut *tx).await?;
        }
        let Some(next) = next else {
            for seq in seqs {
                owed_messages::owe(&mut tx, workstream_id, seq).await?;
            }
            if actor_id == REVIEW_ACTOR {
                review_handoffs::returned(&mut tx, workstream_id).await?;
            }
            let stopped = ahead.running.filter(|_| message.interrupt);
            if let Some(run_id) = &stopped {
                stop_for_steering(&mut tx, workstream_id, run_id, actor_id).await?;
            }
            tx.commit().await?;
            signals::look_again();
            return Ok(Ok(match stopped {
                Some(run_id) => json!({ "interrupted": true, "workstreamId": workstream_id, "runId": run_id, "attachmentCount": refs.len() }),
                None => json!({
                    "queued": true,
                    "workstreamId": workstream_id,
                    "attachmentCount": refs.len(),
                    "note": "Recorded — applies when the current turn ends.",
                }),
            }));
        };
        let started = match next {
            Ok(next) => Ok(next.start(&mut tx, actor_id, &refs).await?),
            Err(error) => Err(error),
        };
        tx.commit().await?;
        hub.wake();
        return Ok(started.map(|mut result| {
            result["attachments"] = json!(refs);
            result["queued"] = json!(false);
            result
        }));
    }
}

/// Stops the run for a message that goes before the rest of its work. A run that has ended is left alone.
pub async fn stop_for_steering(tx: &mut PgConnection, workstream_id: &str, run_id: &str, actor_id: &str) -> Result<()> {
    lock_workstream(tx, workstream_id).await?;
    let stopping: Option<String> =
        sqlx::query_scalar("update runs set finished_at = now() where id = $1 and status not in ('completed','failed','cancelled') returning id")
            .bind(run_id)
            .fetch_optional(&mut *tx)
            .await?;
    if stopping.is_none() {
        return Ok(());
    }
    sqlx::query("insert into run_steering_interrupts (run_id) values ($1) on conflict do nothing").bind(run_id).execute(&mut *tx).await?;
    stream::publish(tx, &stream_cancel_run(run_id)).await?;
    append_workstream(tx, workstream_id, &[("run.stop.requested", json!({ "runId": run_id }))], actor_id).await?;
    Ok(())
}
