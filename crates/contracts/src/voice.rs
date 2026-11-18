//! Voice mode (`voice.ts`): the voice chat on the supervisor surface, what it
//! can point at, and the message the app posts.

use crate::schema::{Issue, PathSegment};
use crate::{contract, view};
use serde_json::Value;

pub const VOICE_CHAT_ID: &str = "voice";

#[contract]
pub enum VoiceTargetKind {
    Project,
    Board,
    Task,
    Workstream,
    Decision,
    Approval,
    Design,
    Settings,
    #[contract(rename = "needs-you")]
    NeedsYou,
}

impl VoiceTargetKind {
    /// The ids a client must send for this kind; the server fills in a missing parent.
    pub fn required(self) -> &'static [&'static str] {
        match self {
            VoiceTargetKind::Project | VoiceTargetKind::Board => &["projectId"],
            VoiceTargetKind::Task | VoiceTargetKind::Design => &["projectId", "taskId"],
            VoiceTargetKind::Workstream => &["workstreamId"],
            VoiceTargetKind::Decision => &["projectId", "conversationId", "actionId"],
            VoiceTargetKind::Approval => &["workstreamId", "approvalId"],
            VoiceTargetKind::Settings | VoiceTargetKind::NeedsYou => &[],
        }
    }
}

fn target_needs_ids(value: &Value) -> Vec<Issue> {
    let Some(kind) = value.get("kind").and_then(Value::as_str) else { return Vec::new() };
    let Some(target) = VoiceTargetKind::ALL.iter().find(|candidate| candidate.as_str() == kind) else { return Vec::new() };
    target
        .required()
        .iter()
        .filter(|field| !value.get(**field).and_then(Value::as_str).is_some_and(|id| !id.is_empty()))
        .map(|field| Issue::custom(vec![PathSegment::from(*field)], format!("A {kind} target requires {field}")))
        .collect()
}

/// Something in the app the voice agent talks about, navigates to or decides on.
#[contract(refine = target_needs_ids)]
pub struct VoiceTarget {
    pub kind: VoiceTargetKind,
    #[contract(min = 1, max = 200)]
    pub project_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub task_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub workstream_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub conversation_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub action_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub approval_id: Option<String>,
}

#[contract]
pub enum VoiceOrigin {
    User,
    System,
}

/// `POST /api/voice/messages`: a transcribed command, or a notice the app raises itself about `about`.
#[contract]
pub struct VoiceMessage {
    #[contract(trim, min = 1, max = 20000)]
    pub text: String,
    #[contract(min = 1, max = 200)]
    pub request_key: String,
    pub origin: Option<VoiceOrigin>,
    pub about: Option<VoiceTarget>,
}

/// The `ui.focus` chat event: the app navigates to `target` and highlights it.
#[view]
pub struct VoiceFocus {
    pub target: VoiceTarget,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_target_kind_needs_exactly_its_own_ids() {
        for kind in VoiceTargetKind::ALL {
            let mut full = json!({ "kind": kind.as_str() });
            for field in kind.required() {
                full[*field] = json!("id_1");
            }
            let target = crate::parse::<VoiceTarget>(&full).unwrap();
            assert_eq!(target.kind, *kind);
            for field in kind.required() {
                let mut partial = full.clone();
                partial.as_object_mut().unwrap().remove(*field);
                let err = crate::parse::<VoiceTarget>(&partial).unwrap_err();
                assert_eq!(err.message(), format!("A {} target requires {field}", kind.as_str()));
                assert_eq!(err.issues[0].path, vec![PathSegment::from(*field)]);
            }
        }
    }

    #[test]
    fn a_notice_carries_its_origin_and_a_checked_target() {
        let notice = json!({ "text": " Waiting ", "requestKey": "k", "origin": "system", "about": { "kind": "approval", "workstreamId": "ws_1", "approvalId": "apv_1" } });
        let message = crate::parse::<VoiceMessage>(&notice).unwrap();
        assert_eq!(message.text, "Waiting");
        assert_eq!(message.origin, Some(VoiceOrigin::System));
        assert_eq!(message.about.unwrap().approval_id.as_deref(), Some("apv_1"));
        let bad = json!({ "text": "Hi", "requestKey": "k", "about": { "kind": "approval", "workstreamId": "ws_1" } });
        let err = crate::parse::<VoiceMessage>(&bad).unwrap_err();
        assert_eq!(err.issues[0].path, vec![PathSegment::from("about"), PathSegment::from("approvalId")]);
    }
}
