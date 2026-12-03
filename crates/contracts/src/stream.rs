//! Messages published through Postgres for whichever process serves
//! `/api/stream` (`stream.ts`).
//!
//! A writer sends `NOTIFY` on [`STREAM_NOTIFY_CHANNEL`] inside the transaction
//! that made the change, so a rolled-back write is never announced. Payloads
//! stay small (Postgres caps them at 8000 bytes): a stored chat or workstream
//! row travels as a pointer to its `seq`, a refreshed workstream projection as
//! its id, and a refresh hint as it is. Whichever process serves the stream
//! (`AUTOPILOT_STREAM`) reads them: the TypeScript API on this channel, or the
//! Rust server on both, since the TypeScript API then publishes its own
//! messages on [`STREAM_API_NOTIFY_CHANNEL`].
//!
//! A `runtime-control` message is not for clients: it tells the worker hub,
//! which holds the runtimes' live connections in the TypeScript API, about a
//! decision this server made about one of them. A `ticket-access` message
//! tells its planning service that a project was granted a value.

use serde_json::{json, Map, Value};

use crate::contract;

pub const STREAM_NOTIFY_CHANNEL: &str = "autopilot_stream";

/// Where the TypeScript API publishes its own messages when the Rust server
/// serves the stream; its bridge does not listen here, so it never republishes them.
pub const STREAM_API_NOTIFY_CHANNEL: &str = "autopilot_stream_api";

/// Postgres refuses a payload of 8000 bytes or more.
pub const STREAM_NOTIFY_MAX_BYTES: usize = 7999;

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

/// A note capture that changed, for the listener to publish its view as `kind: "note-capture"`.
pub fn note_capture_pointer(capture_id: &str) -> Value {
    json!({ "kind": "note-capture", "captureId": capture_id })
}

/// A client message sent whole, when it fits: the listener publishes it as it is.
pub fn whole_message(message: Value) -> Value {
    json!({ "kind": "message", "message": message })
}

/// A refresh hint with the fields its kind carries (`{ kind: "planning", projectId, conversationId }`).
pub fn hint(kind: StreamHintKind, fields: Map<String, Value>) -> Value {
    let mut message = Map::new();
    message.insert("kind".into(), json!(kind.as_str()));
    message.extend(fields);
    Value::Object(message)
}

/// `{ kind: "chat", surface, id }`: one chat changed without a new row (`ChatEngine.changed`).
pub fn chat_hint(surface: &str, id: &str) -> Value {
    json!({ "kind": "chat", "surface": surface, "id": id })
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
    /// Remove finished workstreams' checkouts and kept desktops from the workers (names workstreams, no runtime).
    ReleaseWorkspaces,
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

/// Finished workstreams: the workers that keep their own checkouts or desktops remove theirs.
pub fn release_workspaces(workstream_ids: &[String]) -> Value {
    json!({ "kind": "runtime-control", "action": RuntimeControlAction::ReleaseWorkspaces.as_str(), "workstreamIds": workstream_ids })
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

/// A reply reached an asking agent whose turns the TypeScript API still runs
/// (the Head of Product): it starts that agent's turn for the replies it has
/// not read (`AgentThreads.wake`). The Rust chat engine sends it when a PM
/// turn it finished answered another agent's question.
pub fn agent_wake(surface: &str, id: &str) -> Value {
    json!({ "kind": "agent-wake", "surface": surface, "id": id })
}

/// The Rust plugin host reloaded the plugins in effect
/// (`AUTOPILOT_PLUGIN_HOST=rust`): the TypeScript API reloads its copy of
/// their registries for the callers still in that process.
pub fn plugins_changed() -> Value {
    json!({ "kind": "plugins-changed" })
}

/// A workstream run ended (this server finished its completion): the
/// TypeScript chat engine delivers the chat's next pending message
/// (`ChatEngine.turnEnded`). Sent after the completion's rows, so its
/// listener has published every event of the run first.
pub fn turn_ended(surface: &str, id: &str, status: &str) -> Value {
    json!({ "kind": "turn-ended", "surface": surface, "id": id, "status": status })
}

/// A notification's payload as the listener reads it (`readBridgedMessage`).
#[derive(Debug, Clone, PartialEq)]
pub enum BridgedMessage {
    /// For the worker hub, never for clients; the normalised message.
    RuntimeControl(Value),
    /// For the planning service, never for clients.
    TicketAccess { project_id: String },
    /// For the TypeScript API's agent threads, never for clients.
    AgentWake { surface: String, id: String },
    /// For the TypeScript API's copy of the plugin registries, never for clients.
    PluginsChanged,
    /// For the TypeScript chat engine, never for clients.
    TurnEnded { surface: String, id: String, status: String },
    /// A stored chat row: read it back by `seq` and publish it.
    ChatRow(i64),
    /// A stored workstream row: read it back by `seq` and publish it as `kind: "event"`.
    EventRow(i64),
    /// A workstream's projection changed: publish its view as `kind: "workstream"`.
    WorkstreamView(String),
    /// A note capture changed: publish its view as `kind: "note-capture"`.
    NoteCaptureView(String),
    /// A chat hint, a refresh hint or a whole client message, published as it is.
    Publish(Value),
}

/// JavaScript's `Number.isSafeInteger(value) && value > 0`.
fn seq(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    (number > 0.0 && number.fract() == 0.0 && number <= 9_007_199_254_740_991.0).then_some(number as i64)
}

fn text<'a>(message: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    message.get(key)?.as_str()
}

fn id(message: &Map<String, Value>, key: &str) -> Option<String> {
    text(message, key).filter(|value| !value.is_empty()).map(str::to_string)
}

/// A notification's payload as a message to act on, or `None` for anything else.
pub fn read_bridged_message(payload: &str) -> Option<BridgedMessage> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let message = value.as_object()?;
    match message.get("kind").and_then(Value::as_str) {
        Some("runtime-control") => {
            let action = text(message, "action");
            if action == Some(RuntimeControlAction::PushVault.as_str()) {
                return Some(BridgedMessage::RuntimeControl(push_vault()));
            }
            if action == Some(RuntimeControlAction::CancelRun.as_str()) {
                return id(message, "runId").map(|run_id| BridgedMessage::RuntimeControl(cancel_run(&run_id)));
            }
            if action == Some(RuntimeControlAction::ReleaseWorkspaces.as_str()) {
                let ids: Vec<String> = message.get("workstreamIds")?.as_array()?.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).map(str::to_string).collect();
                return (!ids.is_empty()).then(|| BridgedMessage::RuntimeControl(release_workspaces(&ids)));
            }
            let runtime_id = id(message, "runtimeId")?;
            let action = action.filter(|action| RUNTIME_CONTROL_ACTIONS.contains(action))?;
            let mut normalised = json!({ "kind": "runtime-control", "runtimeId": runtime_id, "action": action });
            if let Some(code) = message.get("code").filter(|code| code.is_number()) {
                normalised["code"] = code.clone();
            }
            if let Some(reason) = message.get("reason").filter(|reason| reason.is_string()) {
                normalised["reason"] = reason.clone();
            }
            Some(BridgedMessage::RuntimeControl(normalised))
        }
        Some("ticket-access") => id(message, "projectId").map(|project_id| BridgedMessage::TicketAccess { project_id }),
        Some("agent-wake") => {
            let (surface, id) = (id(message, "surface")?, id(message, "id")?);
            Some(BridgedMessage::AgentWake { surface, id })
        }
        Some("plugins-changed") => Some(BridgedMessage::PluginsChanged),
        Some("turn-ended") => Some(BridgedMessage::TurnEnded { surface: id(message, "surface")?, id: id(message, "id")?, status: id(message, "status")? }),
        Some("event") => seq(message.get("seq")).map(BridgedMessage::EventRow),
        Some("workstream") => id(message, "workstreamId").map(BridgedMessage::WorkstreamView),
        Some("note-capture") => id(message, "captureId").map(BridgedMessage::NoteCaptureView),
        Some("message") => {
            let whole = message.get("message").filter(|whole| whole.get("kind").is_some_and(Value::is_string))?;
            Some(BridgedMessage::Publish(whole.clone()))
        }
        Some("chat") => {
            if let Some(seq) = seq(message.get("seq")) {
                return Some(BridgedMessage::ChatRow(seq));
            }
            let (surface, id) = (text(message, "surface")?, text(message, "id")?);
            Some(BridgedMessage::Publish(chat_hint(surface, id)))
        }
        Some(kind) if STREAM_HINT_KINDS.contains(&kind) => Some(BridgedMessage::Publish(value.clone())),
        _ => None,
    }
}

/* What `/api/stream` sends a client (`StreamMessage` in `apps/api/src/domain/store.ts`). */

/// A stored workstream row.
pub fn event_message(event: &crate::events::StoredEvent) -> Value {
    json!({ "kind": "event", "seq": event.seq as i64, "event": event })
}

/// A stored row of another chat (a `ChatStoredEvent`), with its seq, surface and chat id beside it.
pub fn chat_message(event: Value) -> Value {
    json!({ "kind": "chat", "seq": event["seq"], "surface": event["surface"], "id": event["chatId"], "event": event })
}

/// A workstream's refreshed view.
pub fn workstream_message(workstream: Value) -> Value {
    json!({ "kind": "workstream", "workstream": workstream })
}

/// One note capture's view.
pub fn note_capture_message(capture: Value) -> Value {
    json!({ "kind": "note-capture", "capture": capture })
}

/// What the stream sends once the replay is done.
pub fn snapshot_message(snapshot: Value) -> Value {
    json!({ "kind": "snapshot", "snapshot": snapshot })
}

/// A message's SSE id: the seq of the stored row it carries, which a client resumes after.
pub fn message_seq(message: &Value) -> Option<i64> {
    let carries_row = match message["kind"].as_str() {
        Some("event") => true,
        Some("chat") => crate::js::truthy(message.get("event")),
        _ => false,
    };
    carries_row.then(|| message["seq"].as_f64()).flatten().map(|seq| seq as i64)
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
        assert_eq!(note_capture_pointer("ncap_1"), json!({ "kind": "note-capture", "captureId": "ncap_1" }));
    }

    #[test]
    fn the_listener_reads_what_stream_ts_reads() {
        assert_eq!(read_bridged_message(r#"{"kind":"chat","seq":42}"#), Some(BridgedMessage::ChatRow(42)));
        assert_eq!(read_bridged_message(r#"{"kind":"event","seq":7}"#), Some(BridgedMessage::EventRow(7)));
        assert_eq!(read_bridged_message(r#"{"kind":"workstream","workstreamId":"ws_1"}"#), Some(BridgedMessage::WorkstreamView("ws_1".into())));
        assert_eq!(read_bridged_message(r#"{"kind":"note-capture","captureId":"c1"}"#), Some(BridgedMessage::NoteCaptureView("c1".into())));
        assert_eq!(
            read_bridged_message(r#"{"kind":"chat","surface":"planning","id":"pconv_1","extra":1}"#),
            Some(BridgedMessage::Publish(json!({ "kind": "chat", "surface": "planning", "id": "pconv_1" })))
        );
        assert_eq!(
            read_bridged_message(r#"{"kind":"planning","projectId":"p1","conversationId":"c1"}"#),
            Some(BridgedMessage::Publish(json!({ "kind": "planning", "projectId": "p1", "conversationId": "c1" })))
        );
        assert_eq!(read_bridged_message(r#"{"kind":"ticket-access","projectId":"p1"}"#), Some(BridgedMessage::TicketAccess { project_id: "p1".into() }));
        assert_eq!(read_bridged_message(&plugins_changed().to_string()), Some(BridgedMessage::PluginsChanged));
        assert_eq!(
            read_bridged_message(&agent_wake("supervisor", "supervisor").to_string()),
            Some(BridgedMessage::AgentWake { surface: "supervisor".into(), id: "supervisor".into() })
        );
        assert_eq!(read_bridged_message(r#"{"kind":"agent-wake","surface":"supervisor"}"#), None);
        assert_eq!(
            read_bridged_message(&turn_ended("workstream", "ws_1", "completed").to_string()),
            Some(BridgedMessage::TurnEnded { surface: "workstream".into(), id: "ws_1".into(), status: "completed".into() })
        );
        assert_eq!(read_bridged_message(r#"{"kind":"turn-ended","surface":"workstream"}"#), None);
        assert_eq!(
            read_bridged_message(&release_workspaces(&["ws_1".into()]).to_string()),
            Some(BridgedMessage::RuntimeControl(json!({ "kind": "runtime-control", "action": "release-workspaces", "workstreamIds": ["ws_1"] })))
        );
        assert_eq!(read_bridged_message(r#"{"kind":"runtime-control","action":"release-workspaces","workstreamIds":[]}"#), None);
        assert_eq!(
            read_bridged_message(r#"{"kind":"runtime-control","runtimeId":"rt_1","action":"disconnect","code":4003,"reason":"r","x":1}"#),
            Some(BridgedMessage::RuntimeControl(runtime_control("rt_1", RuntimeControlAction::Disconnect, Some((4003, "r")))))
        );
        assert_eq!(read_bridged_message(r#"{"kind":"runtime-control","action":"push-vault"}"#), Some(BridgedMessage::RuntimeControl(push_vault())));
        let workstream = json!({ "kind": "workstream", "workstream": { "id": "ws_1" } });
        assert_eq!(read_bridged_message(&whole_message(workstream.clone()).to_string()), Some(BridgedMessage::Publish(workstream)));
        for payload in [
            "not json",
            "[]",
            "null",
            "{}",
            r#"{"kind":"event"}"#,
            r#"{"kind":"workstream"}"#,
            r#"{"kind":"chat"}"#,
            r#"{"kind":"chat","seq":0}"#,
            r#"{"kind":"chat","seq":"42"}"#,
            r#"{"kind":"event","seq":-1}"#,
            r#"{"kind":"event","seq":1.5}"#,
            r#"{"kind":"workstream","workstreamId":""}"#,
            r#"{"kind":"note-capture","captureId":""}"#,
            r#"{"kind":"ticket-access","projectId":""}"#,
            r#"{"kind":"runtime-control","runtimeId":"rt_1","action":"explode"}"#,
            r#"{"kind":"runtime-control","action":"approved"}"#,
            r#"{"kind":"workstream","workstream":{}}"#,
            r#"{"kind":"snapshot"}"#,
            r#"{"kind":"message"}"#,
            r#"{"kind":"message","message":[]}"#,
            r#"{"kind":"message","message":{"seq":1}}"#,
        ] {
            assert_eq!(read_bridged_message(payload), None, "{payload}");
        }
    }

    #[test]
    fn a_message_carrying_a_stored_row_has_its_seq_as_the_id() {
        assert_eq!(message_seq(&json!({ "kind": "event", "seq": 7, "event": {} })), Some(7));
        assert_eq!(message_seq(&json!({ "kind": "chat", "seq": 8, "surface": "planning", "id": "c", "event": {} })), Some(8));
        assert_eq!(message_seq(&json!({ "kind": "chat", "surface": "planning", "id": "c" })), None);
        assert_eq!(message_seq(&json!({ "kind": "workstream", "workstream": {} })), None);
    }
}
