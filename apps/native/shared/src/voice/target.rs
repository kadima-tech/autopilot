//! What the voice agent points at (`VoiceTarget` in the server contract), and
//! the voice chat's events as they arrive on the stream.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum TargetKind {
    Project,
    Board,
    Task,
    Workstream,
    Decision,
    Approval,
    Design,
    Settings,
    #[default]
    NeedsYou,
    /// A kind a later server added.
    Other(String),
}

impl TargetKind {
    pub const KNOWN: [TargetKind; 9] = [
        TargetKind::Project,
        TargetKind::Board,
        TargetKind::Task,
        TargetKind::Workstream,
        TargetKind::Decision,
        TargetKind::Approval,
        TargetKind::Design,
        TargetKind::Settings,
        TargetKind::NeedsYou,
    ];

    pub fn key(&self) -> &str {
        match self {
            TargetKind::Project => "project",
            TargetKind::Board => "board",
            TargetKind::Task => "task",
            TargetKind::Workstream => "workstream",
            TargetKind::Decision => "decision",
            TargetKind::Approval => "approval",
            TargetKind::Design => "design",
            TargetKind::Settings => "settings",
            TargetKind::NeedsYou => "needs-you",
            TargetKind::Other(kind) => kind,
        }
    }
}

impl From<String> for TargetKind {
    fn from(kind: String) -> Self {
        Self::KNOWN
            .into_iter()
            .find(|known| known.key() == kind)
            .unwrap_or(TargetKind::Other(kind))
    }
}

impl From<TargetKind> for String {
    fn from(kind: TargetKind) -> Self {
        kind.key().to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceTarget {
    pub kind: TargetKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
}

/// Who a message to the voice agent is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Origin {
    #[default]
    User,
    System,
}

/// The body of `POST /api/voice/messages`.
pub fn message_body(
    text: &str,
    request_key: &str,
    origin: Origin,
    about: Option<&VoiceTarget>,
) -> Value {
    let mut body = serde_json::json!({ "text": text, "requestKey": request_key });
    if origin == Origin::System {
        body["origin"] = "system".into();
    }
    if let Some(about) = about {
        body["about"] = serde_json::to_value(about).unwrap_or_default();
    }
    body
}

/// One event of the voice chat, as far as voice mode acts on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceEvent {
    /// `agent.message` with `final: true`: the text to speak.
    Reply(String),
    /// `ui.focus`: show this.
    Focus(VoiceTarget),
    /// `turn.status` saying the turn ended badly.
    TurnFailed(String),
}

impl VoiceEvent {
    /// Read a chat stream message's `event` (`{ type, payload }`). Partial
    /// agent messages, the user's own message and anything unknown are `None`.
    pub fn read(event: &Value) -> Option<Self> {
        let payload = event.get("payload")?;
        match event.get("type")?.as_str()? {
            "agent.message" => {
                let done = payload.get("final").and_then(Value::as_bool) == Some(true);
                let text = payload.get("text")?.as_str()?;
                done.then(|| Self::Reply(text.to_owned()))
            }
            "ui.focus" => serde_json::from_value(payload.get("target")?.clone())
                .ok()
                .map(Self::Focus),
            "turn.status" => {
                let status = payload.get("status")?.as_str()?;
                matches!(status, "failed" | "error" | "stopped" | "cancelled" | "canceled").then(|| {
                    let detail = payload
                        .get("error")
                        .or_else(|| payload.get("reason"))
                        .and_then(Value::as_str)
                        .filter(|detail| !detail.trim().is_empty());
                    Self::TurnFailed(match detail {
                        Some(detail) => format!("The agent stopped without a reply: {detail}"),
                        None => "The agent stopped without a reply.".to_owned(),
                    })
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_target_reads_every_known_kind_and_keeps_an_unknown_one() {
        for kind in TargetKind::KNOWN {
            let target: VoiceTarget =
                serde_json::from_value(json!({ "kind": kind.key(), "projectId": "proj_1" }))
                    .unwrap();
            assert_eq!(target.kind, kind);
            assert_eq!(target.project_id.as_deref(), Some("proj_1"));
        }
        let target: VoiceTarget = serde_json::from_value(
            json!({ "kind": "calendar", "taskId": "ptask_1", "later": { "field": true } }),
        )
        .unwrap();
        assert_eq!(target.kind, TargetKind::Other("calendar".into()));
        assert_eq!(target.task_id.as_deref(), Some("ptask_1"));
    }

    #[test]
    fn a_target_is_sent_with_only_the_ids_it_has() {
        let target = VoiceTarget {
            kind: TargetKind::NeedsYou,
            approval_id: Some("apr_1".into()),
            ..VoiceTarget::default()
        };
        assert_eq!(
            serde_json::to_value(&target).unwrap(),
            json!({ "kind": "needs-you", "approvalId": "apr_1" })
        );
    }

    #[test]
    fn a_message_names_its_origin_and_target_only_when_it_has_them() {
        assert_eq!(
            message_body("what is blocked?", "key-1", Origin::User, None),
            json!({ "text": "what is blocked?", "requestKey": "key-1" })
        );
        let about = VoiceTarget {
            kind: TargetKind::Approval,
            approval_id: Some("apr_1".into()),
            ..VoiceTarget::default()
        };
        assert_eq!(
            message_body("A deploy is waiting.", "key-2", Origin::System, Some(&about)),
            json!({
                "text": "A deploy is waiting.",
                "requestKey": "key-2",
                "origin": "system",
                "about": { "kind": "approval", "approvalId": "apr_1" }
            })
        );
    }

    #[test]
    fn only_a_final_agent_message_is_a_reply() {
        let message = |done: Value| {
            json!({ "type": "agent.message", "payload": { "text": "Two are blocked.", "final": done } })
        };
        assert_eq!(
            VoiceEvent::read(&message(json!(true))),
            Some(VoiceEvent::Reply("Two are blocked.".into()))
        );
        assert_eq!(VoiceEvent::read(&message(json!(false))), None);
        assert_eq!(VoiceEvent::read(&message(Value::Null)), None);
    }

    #[test]
    fn focus_and_failed_turns_are_read_and_everything_else_is_ignored() {
        let focus = json!({
            "type": "ui.focus",
            "payload": { "target": { "kind": "task", "taskId": "ptask_1" }, "reason": "you asked" }
        });
        let Some(VoiceEvent::Focus(target)) = VoiceEvent::read(&focus) else {
            panic!("expected a focus");
        };
        assert_eq!((target.kind, target.task_id.as_deref()), (TargetKind::Task, Some("ptask_1")));

        let failed = json!({ "type": "turn.status", "payload": { "status": "failed", "error": "no harness" } });
        assert_eq!(
            VoiceEvent::read(&failed),
            Some(VoiceEvent::TurnFailed(
                "The agent stopped without a reply: no harness".into()
            ))
        );
        for quiet in [
            json!({ "type": "turn.status", "payload": { "status": "running" } }),
            json!({ "type": "user.message", "payload": { "text": "hi" } }),
            json!({ "type": "ui.focus", "payload": {} }),
            json!({ "type": "later.kind", "payload": {} }),
            json!({}),
        ] {
            assert_eq!(VoiceEvent::read(&quiet), None, "{quiet}");
        }
    }
}
