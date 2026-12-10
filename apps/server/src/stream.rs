//! `NOTIFY` runs inside the writing transaction, so a rolled-back write is never announced.

use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::stream::{
    hint, message_seq, note_capture_message, read_bridged_message, workstream_message, BridgedMessage, StreamHintKind,
    STREAM_NOTIFY_CHANNEL,
};
use serde_json::{Map, Value};
use sqlx::postgres::PgListener;
use sqlx::{PgConnection, PgPool};
use tokio::sync::broadcast;

use crate::domain::{note_capture, store, views};

pub async fn publish(tx: &mut PgConnection, message: &Value) -> sqlx::Result<()> {
    sqlx::query("select pg_notify($1, $2)").bind(STREAM_NOTIFY_CHANNEL).bind(message.to_string()).execute(tx).await?;
    Ok(())
}

pub async fn publish_hint(tx: &mut PgConnection, kind: StreamHintKind) -> sqlx::Result<()> {
    publish(tx, &hint(kind, Map::new())).await
}

pub async fn publish_planning(tx: &mut PgConnection, project_id: &str, conversation_id: &str) -> sqlx::Result<()> {
    let mut fields = Map::new();
    fields.insert("projectId".into(), Value::String(project_id.to_string()));
    fields.insert("conversationId".into(), Value::String(conversation_id.to_string()));
    publish(tx, &hint(StreamHintKind::Planning, fields)).await
}

/// How far an open stream may fall behind before it is closed to reconnect and replay.
const BACKLOG: usize = 8192;

#[derive(Clone, Debug)]
pub enum Outgoing {
    /// `seq` is the SSE id, for a stored row; a stream acting as a profile not in `audience` skips it.
    Message { seq: Option<i64>, data: Arc<str>, audience: Arc<[String]> },
    /// Announcements may be missing: every stream ends so its client reconnects and replays.
    Reset,
}

pub struct StreamHub {
    sender: broadcast::Sender<Outgoing>,
}

impl StreamHub {
    /// Listen before any stream opens, so nothing committed after start is missed.
    pub async fn listen(url: &str, db: PgPool) -> anyhow::Result<Arc<StreamHub>> {
        let mut listener = PgListener::connect(url).await?;
        listener.listen(STREAM_NOTIFY_CHANNEL).await?;
        let (sender, _) = broadcast::channel(BACKLOG);
        tokio::spawn(relay(listener, db, sender.clone()));
        Ok(Arc::new(StreamHub { sender }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Outgoing> {
        self.sender.subscribe()
    }
}

async fn relay(mut listener: PgListener, db: PgPool, sender: broadcast::Sender<Outgoing>) {
    let mut lost = false;
    loop {
        match listener.try_recv().await {
            Ok(Some(notification)) => {
                if std::mem::take(&mut lost) {
                    let _ = sender.send(Outgoing::Reset);
                }
                if let Some(message) = resolve(&db, notification.payload()).await {
                    let _ = sender.send(message);
                }
            }
            Ok(None) => {
                eprintln!("[server] stream: the notification connection dropped; open streams reconnect and replay");
                lost = false;
                let _ = sender.send(Outgoing::Reset);
            }
            Err(err) => {
                eprintln!("[server] stream: listening failed ({err}); retrying");
                lost = true;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

/// `None` for a message not meant for clients or a row that is gone.
async fn resolve(db: &PgPool, payload: &str) -> Option<Outgoing> {
    let message: anyhow::Result<Option<Value>> = match read_bridged_message(payload)? {
        BridgedMessage::RuntimeControl(_) => return None,
        BridgedMessage::ChatRow(seq) => store::chat_message_at(db, seq).await.map_err(Into::into),
        BridgedMessage::EventRow(seq) => store::event_message_at(db, seq).await.map_err(Into::into),
        BridgedMessage::WorkstreamView(id) => views::load_workstream_view(db, &id).await.map(|view| view.map(workstream_message)).map_err(Into::into),
        BridgedMessage::NoteCaptureView(id) => match note_capture::get(db, &id).await {
            Ok(capture) => capture.map(|capture| serde_json::to_value(capture).map(note_capture_message)).transpose().map_err(Into::into),
            Err(err) => Err(err.into()),
        },
        BridgedMessage::Publish(message) => Ok(Some(message)),
    };
    let message = match message {
        Ok(Some(message)) => match crate::profile_scope::audience(db, &[&message]).await {
            Ok(mut audience) => Ok(Some((message, audience.pop().unwrap_or_default()))),
            Err(err) => Err(err.into()),
        },
        Ok(None) => Ok(None),
        Err(err) => Err(err),
    };
    match message {
        Ok(message) => message.map(|(message, audience)| Outgoing::Message { seq: message_seq(&message), data: message.to_string().into(), audience: audience.into() }),
        Err(err) => {
            eprintln!("[server] stream: could not read back {payload}: {err:#}");
            None
        }
    }
}
