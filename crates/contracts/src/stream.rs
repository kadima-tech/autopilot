//! Messages published through Postgres for whichever process serves
//! `/api/stream` (`stream.ts`).
//!
//! A writer sends `NOTIFY` on [`STREAM_NOTIFY_CHANNEL`] inside the transaction
//! that made the change, so a rolled-back write is never announced. Payloads
//! stay small (Postgres caps them at 8000 bytes): a stored chat row travels as
//! a pointer to its `seq`, and a refresh hint as it is. This side builds them;
//! the TypeScript API, which still serves the stream, reads them.

use serde_json::{json, Map, Value};

use crate::contract;

pub const STREAM_NOTIFY_CHANNEL: &str = "autopilot_stream";

/// Refresh hints: idempotent, small, and meaningful to an open client as they are.
#[contract(rename_all = "kebab-case")]
pub enum StreamHintKind {
    Planning,
    Design,
    Board,
    Notes,
    NoteCaptures,
    Projects,
    Runtime,
    Workspace,
    Canvas,
}

pub const STREAM_HINT_KINDS: &[&str] = StreamHintKind::WIRE;

/// A stored chat row, for the listener to read back by `seq` and publish.
pub fn chat_pointer(seq: i64) -> Value {
    json!({ "kind": "chat", "seq": seq })
}

/// A refresh hint with the fields its kind carries (`{ kind: "planning", projectId, conversationId }`).
pub fn hint(kind: StreamHintKind, fields: Map<String, Value>) -> Value {
    let mut message = Map::new();
    message.insert("kind".into(), json!(kind.as_str()));
    message.extend(fields);
    Value::Object(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_have_the_shapes_the_listener_reads() {
        assert_eq!(chat_pointer(42), json!({ "kind": "chat", "seq": 42 }));
        assert_eq!(hint(StreamHintKind::Projects, Map::new()), json!({ "kind": "projects" }));
        let fields = json!({ "projectId": "p1", "conversationId": "c1" }).as_object().unwrap().clone();
        assert_eq!(
            hint(StreamHintKind::Planning, fields),
            json!({ "kind": "planning", "projectId": "p1", "conversationId": "c1" })
        );
        assert_eq!(StreamHintKind::NoteCaptures.as_str(), "note-captures");
    }
}
