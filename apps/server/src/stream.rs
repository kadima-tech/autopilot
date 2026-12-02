//! Announcing a write to open clients.
//!
//! `/api/stream` is still served by the TypeScript API, so this server
//! announces its writes through Postgres: `NOTIFY` on the stream channel, in
//! the transaction that made the change. Postgres delivers it only when the
//! transaction commits, so a rolled-back write is never announced. The
//! message shapes are `autopilot_contracts::stream`.

use autopilot_contracts::stream::{hint, StreamHintKind, STREAM_NOTIFY_CHANNEL};
use serde_json::{Map, Value};
use sqlx::PgConnection;

/// Send one message on the stream channel, as part of `tx`'s transaction.
pub async fn publish(tx: &mut PgConnection, message: &Value) -> sqlx::Result<()> {
    sqlx::query("select pg_notify($1, $2)").bind(STREAM_NOTIFY_CHANNEL).bind(message.to_string()).execute(tx).await?;
    Ok(())
}

/// A refresh hint with no fields (`{ kind: "projects" }`).
pub async fn publish_hint(tx: &mut PgConnection, kind: StreamHintKind) -> sqlx::Result<()> {
    publish(tx, &hint(kind, Map::new())).await
}

/// `{ kind: "planning", projectId, conversationId }`: a project's planning view changed.
pub async fn publish_planning(tx: &mut PgConnection, project_id: &str, conversation_id: &str) -> sqlx::Result<()> {
    let mut fields = Map::new();
    fields.insert("projectId".into(), Value::String(project_id.to_string()));
    fields.insert("conversationId".into(), Value::String(conversation_id.to_string()));
    publish(tx, &hint(StreamHintKind::Planning, fields)).await
}
