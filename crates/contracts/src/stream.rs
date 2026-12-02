//! Messages published through Postgres for whichever process serves
//! `/api/stream` (`stream.ts`).
//!
//! A writer sends `NOTIFY` on [`STREAM_NOTIFY_CHANNEL`] inside the transaction
//! that made the change, so a rolled-back write is never announced. Payloads
//! stay small (Postgres caps them at 8000 bytes): a stored chat or workstream
//! row travels as a pointer to its `seq`, a refreshed workstream projection as
//! its id, and a refresh hint as it is. This side builds them;
//! the TypeScript API, which still serves the stream, reads them.
//!
//! A `runtime-control` message is not for clients: it tells the worker hub,
//! which holds the runtimes' live connections in the TypeScript API, about a
//! decision this server made about one of them. A `ticket-access` message
//! tells its planning service that a project was granted a value.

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

/// A stored workstream row, for the listener to read back by `seq` and publish as `kind: "event"`.
pub fn event_pointer(seq: i64) -> Value {
    json!({ "kind": "event", "seq": seq })
}

/// A workstream whose projection changed, for the listener to publish its view as `kind: "workstream"`.
pub fn workstream_pointer(workstream_id: &str) -> Value {
    json!({ "kind": "workstream", "workstreamId": workstream_id })
}

/// A refresh hint with the fields its kind carries (`{ kind: "planning", projectId, conversationId }`).
pub fn hint(kind: StreamHintKind, fields: Map<String, Value>) -> Value {
    let mut message = Map::new();
    message.insert("kind".into(), json!(kind.as_str()));
    message.extend(fields);
    Value::Object(message)
}

/// What the worker hub does about one runtime after this server decided about it.
#[contract(rename_all = "kebab-case")]
pub enum RuntimeControlAction {
    /// Trust the open connection.
    Approved,
    /// Reread its agent limit.
    Limit,
    /// Close it.
    Disconnect,
    /// Send every approved connection a fresh copy of the vault (install-wide, no runtime).
    PushVault,
    /// Tell the worker holding a cancelled run's lease to stop (names a run, no runtime).
    CancelRun,
}

pub const RUNTIME_CONTROL_ACTIONS: &[&str] = RuntimeControlAction::WIRE;

/// A runtime decision for the worker hub; `close` is the WebSocket close code and reason of a disconnect.
pub fn runtime_control(runtime_id: &str, action: RuntimeControlAction, close: Option<(u16, &str)>) -> Value {
    let mut message = json!({ "kind": "runtime-control", "runtimeId": runtime_id, "action": action.as_str() });
    if let Some((code, reason)) = close {
        message["code"] = json!(code);
        message["reason"] = json!(reason);
    }
    message
}

/// A run was cancelled: the worker holding its lease is told to stop.
pub fn cancel_run(run_id: &str) -> Value {
    json!({ "kind": "runtime-control", "action": RuntimeControlAction::CancelRun.as_str(), "runId": run_id })
}

/// The vault or a subscription account changed: every approved runtime gets a fresh vault copy.
pub fn push_vault() -> Value {
    json!({ "kind": "runtime-control", "action": RuntimeControlAction::PushVault.as_str() })
}

/// A value was granted to this project: the planning service, still in the
/// TypeScript API, starts the tickets it unblocked (`ticketAccessChanged`).
pub fn ticket_access(project_id: &str) -> Value {
    json!({ "kind": "ticket-access", "projectId": project_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_have_the_shapes_the_listener_reads() {
        assert_eq!(chat_pointer(42), json!({ "kind": "chat", "seq": 42 }));
        assert_eq!(event_pointer(7), json!({ "kind": "event", "seq": 7 }));
        assert_eq!(workstream_pointer("ws_1"), json!({ "kind": "workstream", "workstreamId": "ws_1" }));
        assert_eq!(hint(StreamHintKind::Projects, Map::new()), json!({ "kind": "projects" }));
        let fields = json!({ "projectId": "p1", "conversationId": "c1" }).as_object().unwrap().clone();
        assert_eq!(
            hint(StreamHintKind::Planning, fields),
            json!({ "kind": "planning", "projectId": "p1", "conversationId": "c1" })
        );
        assert_eq!(StreamHintKind::NoteCaptures.as_str(), "note-captures");
        assert_eq!(
            runtime_control("rt_1", RuntimeControlAction::Disconnect, Some((4003, "runtime rejected"))),
            json!({ "kind": "runtime-control", "runtimeId": "rt_1", "action": "disconnect", "code": 4003, "reason": "runtime rejected" })
        );
        assert_eq!(runtime_control("rt_1", RuntimeControlAction::Approved, None), json!({ "kind": "runtime-control", "runtimeId": "rt_1", "action": "approved" }));
        assert_eq!(push_vault(), json!({ "kind": "runtime-control", "action": "push-vault" }));
        assert_eq!(cancel_run("run_1"), json!({ "kind": "runtime-control", "action": "cancel-run", "runId": "run_1" }));
        assert_eq!(ticket_access("p1"), json!({ "kind": "ticket-access", "projectId": "p1" }));
    }
}
