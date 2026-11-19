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
    Notes,
    #[contract(rename = "head-of-product")]
    HeadOfProduct,
    #[contract(rename = "settings-section")]
    SettingsSection,
}

impl VoiceTargetKind {
    /// The fields a client must send for this kind; the server fills in a missing parent.
    pub fn required(self) -> &'static [&'static str] {
        match self {
            VoiceTargetKind::Project | VoiceTargetKind::Board | VoiceTargetKind::Notes => &["projectId"],
            VoiceTargetKind::Task | VoiceTargetKind::Design => &["projectId", "taskId"],
            VoiceTargetKind::Workstream => &["workstreamId"],
            VoiceTargetKind::Decision => &["projectId", "conversationId", "actionId"],
            VoiceTargetKind::Approval => &["workstreamId", "approvalId"],
            VoiceTargetKind::Settings | VoiceTargetKind::NeedsYou | VoiceTargetKind::HeadOfProduct => &[],
            VoiceTargetKind::SettingsSection => &["section"],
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
#[contract(refine = target_needs_ids, derive(Eq))]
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
    /// A section of the app's Settings, by its layout id (`voice`, `accounts`).
    #[contract(min = 1, max = 80)]
    pub section: Option<String>,
}

impl VoiceTarget {
    /// A target of `kind` naming nothing yet.
    pub fn of(kind: VoiceTargetKind) -> Self {
        Self { kind, project_id: None, task_id: None, workstream_id: None, conversation_id: None, action_id: None, approval_id: None, section: None }
    }
}

#[contract]
pub enum VoiceOrigin {
    User,
    System,
}

/// What the app is showing when the user speaks, so "this ticket" and "the board" have something to refer to.
#[contract(derive(Default, Eq))]
pub struct VoiceView {
    /// The view on show, by its layout id (`engineering`, `planning`, `design`, `projects`).
    #[contract(min = 1, max = 80)]
    pub screen: String,
    #[contract(min = 1, max = 200)]
    pub project_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub workstream_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub task_id: Option<String>,
    #[contract(min = 1, max = 80)]
    pub tab: Option<String>,
    #[contract(min = 1, max = 200)]
    pub conversation_id: Option<String>,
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
    pub view: Option<VoiceView>,
}

/// On a voice chat's final `agent.message`: the tier that answered (0 no model, 1 Jev, 2 the agent) and how long it took.
#[view(derive(Eq, Copy))]
pub struct VoiceVia {
    pub tier: u8,
    pub ms: u64,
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
        let old = crate::parse::<VoiceMessage>(&json!({ "text": "Hi", "requestKey": "k" })).unwrap();
        assert_eq!(old.view, None, "a body from before `view` still parses");
        let bad = json!({ "text": "Hi", "requestKey": "k", "about": { "kind": "approval", "workstreamId": "ws_1" } });
        let err = crate::parse::<VoiceMessage>(&bad).unwrap_err();
        assert_eq!(err.issues[0].path, vec![PathSegment::from("about"), PathSegment::from("approvalId")]);
    }

    #[test]
    fn the_view_and_the_new_target_kinds_round_trip() {
        let body = json!({ "text": "Open this", "requestKey": "k", "view": { "screen": "planning", "projectId": "proj_1", "taskId": "ptask_1", "tab": "board" } });
        let message = crate::parse::<VoiceMessage>(&body).unwrap();
        assert_eq!(message.view.as_ref().unwrap().task_id.as_deref(), Some("ptask_1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), body);
        assert!(crate::parse::<VoiceMessage>(&json!({ "text": "Hi", "requestKey": "k", "view": { "projectId": "proj_1" } })).is_err());

        for target in [
            json!({ "kind": "notes", "projectId": "proj_1" }),
            json!({ "kind": "head-of-product" }),
            json!({ "kind": "settings-section", "section": "voice" }),
        ] {
            let parsed = crate::parse::<VoiceTarget>(&target).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), target);
        }
        let via: VoiceVia = serde_json::from_value(json!({ "tier": 1, "ms": 412 })).unwrap();
        assert_eq!((via.tier, via.ms), (1, 412));
    }
}
