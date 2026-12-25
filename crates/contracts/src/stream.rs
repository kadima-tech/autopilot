use serde_json::{json, Map, Value};

use crate::contract;

pub const STREAM_NOTIFY_CHANNEL: &str = "autopilot_stream";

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
    Pending,
    Activity,
}

pub const STREAM_HINT_KINDS: &[&str] = StreamHintKind::WIRE;

pub struct StreamMessageDoc {
    pub kind: &'static str,
    pub fields: &'static [&'static str],
    pub doc: &'static str,
}

pub const STREAM_MESSAGES: &[StreamMessageDoc] = &[
    StreamMessageDoc { kind: "event", fields: &["seq", "event"], doc: "A stored workstream row." },
    StreamMessageDoc {
        kind: "chat",
        fields: &["seq", "surface", "id", "event"],
        doc: "A stored row from a chat other than a workstream. It travels as its own kind so every consumer of `kind: \"event\"` keeps seeing workstream rows only.",
    },
    StreamMessageDoc { kind: "chat", fields: &["surface", "id"], doc: "A chat's turn or cards changed without a stored row; clients refetch its view." },
    StreamMessageDoc { kind: "workstream", fields: &["workstream"], doc: "A workstream's view changed; `workstream` is the new view." },
    StreamMessageDoc { kind: "planning", fields: &["projectId", "conversationId"], doc: "" },
    StreamMessageDoc { kind: "design", fields: &[], doc: "" },
    StreamMessageDoc { kind: "board", fields: &[], doc: "" },
    StreamMessageDoc { kind: "notes", fields: &["projectId"], doc: "" },
    StreamMessageDoc { kind: "note-capture", fields: &["capture"], doc: "A note capture changed; `capture` is its view." },
    StreamMessageDoc { kind: "note-captures", fields: &[], doc: "" },
    StreamMessageDoc { kind: "projects", fields: &[], doc: "" },
    StreamMessageDoc { kind: "runtime", fields: &[], doc: "" },
    StreamMessageDoc { kind: "workspace", fields: &[], doc: "" },
    StreamMessageDoc { kind: "canvas", fields: &["projectId"], doc: "" },
    StreamMessageDoc { kind: "pending", fields: &["projectId"], doc: "What waits on the user in this project changed, or what they handled; clients refetch `GET /api/pending`, `GET /api/pending/handled` and the project's view, whose `activity` can say what waits." },
    StreamMessageDoc { kind: "activity", fields: &["projectId"], doc: "What the project manager is doing may have changed; clients refetch the project's view." },
    StreamMessageDoc { kind: "ready", fields: &[], doc: "" },
];

pub fn chat_pointer(seq: i64) -> Value {
    json!({ "kind": "chat", "seq": seq })
}

pub fn event_pointer(seq: i64) -> Value {
    json!({ "kind": "event", "seq": seq })
}

pub fn workstream_pointer(workstream_id: &str) -> Value {
    json!({ "kind": "workstream", "workstreamId": workstream_id })
}

pub fn note_capture_pointer(capture_id: &str) -> Value {
    json!({ "kind": "note-capture", "captureId": capture_id })
}

pub fn whole_message(message: Value) -> Value {
    json!({ "kind": "message", "message": message })
}

pub fn hint(kind: StreamHintKind, fields: Map<String, Value>) -> Value {
    let mut message = Map::new();
    message.insert("kind".into(), json!(kind.as_str()));
    message.extend(fields);
    Value::Object(message)
}

pub fn chat_hint(surface: &str, id: &str) -> Value {
    json!({ "kind": "chat", "surface": surface, "id": id })
}

/// What the worker hub tells the workers after a change that committed.
#[contract(rename_all = "kebab-case")]
pub enum RuntimeControlAction {
    CancelRun,
    ReleaseWorkspaces,
}

pub const RUNTIME_CONTROL_ACTIONS: &[&str] = RuntimeControlAction::WIRE;

pub fn cancel_run(run_id: &str) -> Value {
    json!({ "kind": "runtime-control", "action": RuntimeControlAction::CancelRun.as_str(), "runId": run_id })
}

pub fn release_workspaces(workstream_ids: &[String]) -> Value {
    json!({ "kind": "runtime-control", "action": RuntimeControlAction::ReleaseWorkspaces.as_str(), "workstreamIds": workstream_ids })
}

#[derive(Debug, Clone, PartialEq)]
pub enum BridgedMessage {
    RuntimeControl(Value),
    ChatRow(i64),
    EventRow(i64),
    WorkstreamView(String),
    NoteCaptureView(String),
    Publish(Value),
}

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

pub fn read_bridged_message(payload: &str) -> Option<BridgedMessage> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let message = value.as_object()?;
    match message.get("kind").and_then(Value::as_str) {
        Some("runtime-control") => {
            let action = text(message, "action");
            if action == Some(RuntimeControlAction::CancelRun.as_str()) {
                return id(message, "runId").map(|run_id| BridgedMessage::RuntimeControl(cancel_run(&run_id)));
            }
            if action == Some(RuntimeControlAction::ReleaseWorkspaces.as_str()) {
                let ids: Vec<String> = message.get("workstreamIds")?.as_array()?.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).map(str::to_string).collect();
                return (!ids.is_empty()).then(|| BridgedMessage::RuntimeControl(release_workspaces(&ids)));
            }
            None
        }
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

pub fn event_message(event: &crate::events::StoredEvent) -> Value {
    json!({ "kind": "event", "seq": event.seq as i64, "event": event })
}

pub fn chat_message(event: Value) -> Value {
    json!({ "kind": "chat", "seq": event["seq"], "surface": event["surface"], "id": event["chatId"], "event": event })
}

pub fn workstream_message(workstream: Value) -> Value {
    json!({ "kind": "workstream", "workstream": workstream })
}

pub fn note_capture_message(capture: Value) -> Value {
    json!({ "kind": "note-capture", "capture": capture })
}

pub fn snapshot_message(snapshot: Value) -> Value {
    json!({ "kind": "snapshot", "snapshot": snapshot })
}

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
        assert_eq!(cancel_run("run_1"), json!({ "kind": "runtime-control", "action": "cancel-run", "runId": "run_1" }));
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
        assert_eq!(
            read_bridged_message(&release_workspaces(&["ws_1".into()]).to_string()),
            Some(BridgedMessage::RuntimeControl(json!({ "kind": "runtime-control", "action": "release-workspaces", "workstreamIds": ["ws_1"] })))
        );
        assert_eq!(read_bridged_message(r#"{"kind":"runtime-control","action":"release-workspaces","workstreamIds":[]}"#), None);
        for retired in [
            r#"{"kind":"runtime-control","runtimeId":"rt_1","action":"disconnect","code":4003,"reason":"r"}"#,
            r#"{"kind":"runtime-control","action":"push-vault"}"#,
            r#"{"kind":"ticket-access","projectId":"p1"}"#,
            r#"{"kind":"plugins-changed"}"#,
        ] {
            assert_eq!(read_bridged_message(retired), None, "{retired}");
        }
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

    #[test]
    fn every_hint_kind_is_a_documented_stream_message() {
        for kind in STREAM_HINT_KINDS {
            assert!(STREAM_MESSAGES.iter().any(|message| message.kind == *kind), "{kind} is missing from STREAM_MESSAGES");
        }
    }
}
