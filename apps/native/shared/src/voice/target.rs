//! The voice chat as the app sends to it and reads from it: the message body
//! (`VoiceMessage` in the server contract) and the chat's events as they
//! arrive on the stream.

use autopilot_contracts::voice::{
    VoiceMessage, VoiceOrigin, VoiceRoute, VoiceTarget, VoiceVia, VoiceView,
};
use serde_json::Value;

/// The body of `POST /api/voice/messages`. `view` is what the app is showing,
/// so the server can tell what "this" and "the board" mean.
pub fn message_body(
    text: &str,
    request_key: &str,
    origin: VoiceOrigin,
    about: Option<&VoiceTarget>,
    view: Option<&VoiceView>,
) -> Value {
    let message = VoiceMessage {
        text: text.to_owned(),
        request_key: request_key.to_owned(),
        origin: (origin == VoiceOrigin::System).then_some(origin),
        about: about.cloned(),
        view: view.cloned(),
    };
    serde_json::to_value(message).unwrap_or_default()
}

/// One event of the voice chat, as far as voice mode acts on it.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    /// `agent.message` with `final: true`: the text to speak, and which tier
    /// answered when the server says.
    Reply { text: String, via: Option<VoiceVia> },
    /// `ui.focus`: show this. A target of a kind this build does not know is
    /// not read, so the app stays where it is.
    Focus(VoiceTarget),
    /// `turn.status` saying the turn ended badly.
    TurnFailed(String),
    /// `voice.route`: the command went to the agent, and why. It arrives
    /// before the agent starts.
    Route(VoiceRoute),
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
                let via = payload
                    .get("via")
                    .and_then(|via| serde_json::from_value(via.clone()).ok());
                done.then(|| Self::Reply {
                    text: text.to_owned(),
                    via,
                })
            }
            "ui.focus" => serde_json::from_value(payload.get("target")?.clone())
                .ok()
                .map(Self::Focus),
            "voice.route" => serde_json::from_value(payload.clone())
                .ok()
                .map(Self::Route),
            "turn.status" => {
                let status = payload.get("status")?.as_str()?;
                matches!(
                    status,
                    "failed" | "error" | "stopped" | "cancelled" | "canceled"
                )
                .then(|| {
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
    use autopilot_contracts::voice::VoiceTargetKind;
    use serde_json::json;

    #[test]
    fn a_target_reads_every_known_kind_and_ignores_fields_it_does_not_know() {
        for kind in VoiceTargetKind::ALL {
            let target: VoiceTarget = serde_json::from_value(
                json!({ "kind": kind.as_str(), "projectId": "proj_1", "later": { "field": true } }),
            )
            .unwrap();
            assert_eq!(target.kind, *kind);
            assert_eq!(target.project_id.as_deref(), Some("proj_1"));
        }
    }

    #[test]
    fn a_target_is_sent_with_only_the_ids_it_has() {
        let target = VoiceTarget {
            approval_id: Some("apr_1".into()),
            ..VoiceTarget::of(VoiceTargetKind::NeedsYou)
        };
        assert_eq!(
            serde_json::to_value(&target).unwrap(),
            json!({ "kind": "needs-you", "approvalId": "apr_1" })
        );
    }

    #[test]
    fn a_message_names_its_origin_target_and_view_only_when_it_has_them() {
        assert_eq!(
            message_body("what is blocked?", "key-1", VoiceOrigin::User, None, None),
            json!({ "text": "what is blocked?", "requestKey": "key-1" })
        );
        let about = VoiceTarget {
            approval_id: Some("apr_1".into()),
            ..VoiceTarget::of(VoiceTargetKind::Approval)
        };
        assert_eq!(
            message_body(
                "A deploy is waiting.",
                "key-2",
                VoiceOrigin::System,
                Some(&about),
                None
            ),
            json!({
                "text": "A deploy is waiting.",
                "requestKey": "key-2",
                "origin": "system",
                "about": { "kind": "approval", "approvalId": "apr_1" }
            })
        );
        let view = VoiceView {
            screen: "planning".into(),
            project_id: Some("proj_1".into()),
            tab: Some("board".into()),
            ..VoiceView::default()
        };
        assert_eq!(
            message_body("open this", "key-3", VoiceOrigin::User, None, Some(&view)),
            json!({
                "text": "open this",
                "requestKey": "key-3",
                "view": { "screen": "planning", "projectId": "proj_1", "tab": "board" }
            })
        );
    }

    #[test]
    fn only_a_final_agent_message_is_a_reply_and_it_carries_its_tier_when_sent() {
        let message = |done: Value| json!({ "type": "agent.message", "payload": { "text": "Two are blocked.", "final": done } });
        assert_eq!(
            VoiceEvent::read(&message(json!(true))),
            Some(VoiceEvent::Reply {
                text: "Two are blocked.".into(),
                via: None
            })
        );
        assert_eq!(VoiceEvent::read(&message(json!(false))), None);
        assert_eq!(VoiceEvent::read(&message(Value::Null)), None);

        let fast = json!({ "type": "agent.message", "payload": { "text": "Done.", "final": true, "via": { "tier": 1, "ms": 412 } } });
        assert_eq!(
            VoiceEvent::read(&fast),
            Some(VoiceEvent::Reply {
                text: "Done.".into(),
                via: Some(VoiceVia {
                    tier: 1,
                    ms: 412,
                    ..VoiceVia::default()
                })
            })
        );
        let slow = json!({ "type": "agent.message", "payload": { "text": "Done.", "final": true,
            "via": { "tier": 2, "ms": 9000, "reason": "low_confidence", "confidence": 0.42, "threshold": 0.6 } } });
        let Some(VoiceEvent::Reply { via: Some(via), .. }) = VoiceEvent::read(&slow) else {
            panic!("expected a reply with its route");
        };
        assert_eq!(
            via.route().map(|route| (route.reason, route.confidence)),
            Some(("low_confidence".into(), Some(0.42)))
        );
        let odd = json!({ "type": "agent.message", "payload": { "text": "Done.", "final": true, "via": "soon" } });
        assert!(matches!(
            VoiceEvent::read(&odd),
            Some(VoiceEvent::Reply { via: None, .. })
        ));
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
        assert_eq!(
            (target.kind, target.task_id.as_deref()),
            (VoiceTargetKind::Task, Some("ptask_1"))
        );

        let failed = json!({ "type": "turn.status", "payload": { "status": "failed", "error": "no harness" } });
        assert_eq!(
            VoiceEvent::read(&failed),
            Some(VoiceEvent::TurnFailed(
                "The agent stopped without a reply: no harness".into()
            ))
        );
        let route = json!({ "type": "voice.route", "payload": { "tier": 2, "reason": "jev_failed:timeout", "projectIds": ["proj_1"] } });
        assert_eq!(
            VoiceEvent::read(&route),
            Some(VoiceEvent::Route(VoiceRoute {
                reason: "jev_failed:timeout".into(),
                ..VoiceRoute::default()
            }))
        );
        let view = json!({ "type": "ui.focus", "payload": { "target": { "kind": "view", "screen": "planning", "tab": "board" }, "reason": "x" } });
        let Some(VoiceEvent::Focus(target)) = VoiceEvent::read(&view) else {
            panic!("expected a focus");
        };
        assert_eq!(
            (target.kind, target.screen.as_deref(), target.tab.as_deref()),
            (VoiceTargetKind::View, Some("planning"), Some("board"))
        );

        for quiet in [
            json!({ "type": "voice.route", "payload": { "tier": 2 } }),
            json!({ "type": "turn.status", "payload": { "status": "running" } }),
            json!({ "type": "user.message", "payload": { "text": "hi" } }),
            json!({ "type": "ui.focus", "payload": {} }),
            json!({ "type": "ui.focus", "payload": { "target": { "kind": "calendar", "projectId": "proj_1" } } }),
            json!({ "type": "later.kind", "payload": {} }),
            json!({}),
        ] {
            assert_eq!(VoiceEvent::read(&quiet), None, "{quiet}");
        }
    }
}
