//! The planning chat's backend: the PM or breakout conversation's chat ref,
//! composer, sends, stop and decisions over `/api/planning/conversations`.

use autopilot_chat::{ChatBackend, Extras, Outcome, SendRequest};
use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::chat::{ChatRef, ChatView as ChatPage, ComposerSpec};
use autopilot_shared::planning::{
    message_body, open_decisions, PlanningConversation, PlanningTarget,
};
use autopilot_shared::stream::StreamMessage;

pub struct PlanningBackend {
    pub(super) conversation: PlanningConversation,
}

impl ChatBackend for PlanningBackend {
    fn chat(&self) -> ChatRef {
        ChatRef {
            surface: self.conversation.surface(),
            id: self.conversation.id.clone(),
        }
    }

    fn project_id(&self) -> Option<String> {
        Some(self.conversation.project_id.clone())
    }

    fn composer(&self) -> ComposerSpec {
        self.conversation.composer()
    }

    fn working(&self) -> &'static str {
        if self.conversation.is_breakout() {
            "Breakout agent is working…"
        } else {
            "Project manager is working…"
        }
    }

    fn extras(&self, _: &ApiClient, view: &ChatPage) -> ApiResult<Extras> {
        Ok(Extras {
            locked: self.conversation.is_external(),
            open_decisions: open_decisions(&view.entries),
            ..Default::default()
        })
    }

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        let body = message_body(
            &request.text,
            &request.request_key,
            request.harness.adapter.as_deref(),
            request.harness.profile_id.as_deref(),
            request.harness.model.as_deref(),
        );
        client
            .planning_message(&self.conversation.id, body)
            .map(|_| None)
            .map_err(|error| error.message())
    }

    fn stop(&self, client: &ApiClient) -> Outcome {
        client
            .planning_stop(&self.conversation.id)
            .map(|_| None)
            .map_err(|error| error.message())
    }

    fn decide(&self, client: &ApiClient, target: &str, decision: &str) -> Outcome {
        let result = match PlanningTarget::parse(target) {
            Some(PlanningTarget::Action {
                conversation_id,
                action_id,
            }) => client.planning_action(&conversation_id, &action_id, decision),
            Some(PlanningTarget::Refinement {
                session_id,
                action_id,
            }) => client.planning_refinement(
                &self.conversation.id,
                &session_id,
                decision,
                action_id.as_deref(),
            ),
            _ => return Err("This item can no longer be decided here.".to_owned()),
        };
        result.map(|_| None).map_err(|error| error.message())
    }

    fn changed(&self, message: &StreamMessage) -> bool {
        match message {
            StreamMessage::Chat { surface, id } => {
                *id == self.conversation.id && matches!(surface.as_str(), "planning" | "breakout")
            }
            StreamMessage::Planning {
                conversation_id, ..
            } => *conversation_id == self.conversation.id,
            _ => false,
        }
    }

    fn local(&self, target: &str, _: &str) -> bool {
        matches!(
            PlanningTarget::parse(target),
            Some(PlanningTarget::Breakout { .. } | PlanningTarget::Memory { .. })
        )
    }
}
