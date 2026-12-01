//! The planning chat's backend: the PM or breakout conversation's chat ref,
//! composer, sends, stop and decisions over `/api/planning/conversations`.
//! Planning's conversations use it, and so does any view that hosts a
//! breakout of its own (the design canvas's agent).

use autopilot_chat::widgets::approval_command;
use autopilot_chat::{ChatBackend, Extras, Outcome, SendRequest};
use autopilot_shared::api::{run_command, ApiClient, ApiResult};
use autopilot_shared::chat::DeliveryMode;
use autopilot_shared::harness::RequestFields;
use autopilot_shared::chat::{
    approval_ids, open_approvals, revoke_payload, save_payload, ChatRef, ChatView as ChatPage, ComposerSpec, ConfigurationScope,
};
use autopilot_shared::planning::{
    message_body_with_mode, open_decisions, PlanningConversation, PlanningTarget,
};
use autopilot_shared::stream::StreamMessage;

pub struct PlanningBackend {
    conversation: PlanningConversation,
    /// What the composer says while the agent works, when the host names it.
    working: Option<&'static str>,
    /// What the idle composer asks for, when the host names it.
    placeholder: Option<&'static str>,
}

impl PlanningBackend {
    pub fn new(conversation: PlanningConversation) -> Self {
        Self {
            conversation,
            working: None,
            placeholder: None,
        }
    }

    /// Say what the idle composer asks for ("Feedback for the next round…").
    pub fn placeholder(mut self, text: &'static str) -> Self {
        self.placeholder = Some(text);
        self
    }

    /// Say what the agent is called while it works ("Design agent is working…").
    pub fn working(mut self, label: &'static str) -> Self {
        self.working = Some(label);
        self
    }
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
        let mut spec = self.conversation.composer();
        if let Some(text) = self.placeholder {
            spec.placeholder.idle = text.to_owned();
        }
        spec
    }

    fn working(&self) -> &'static str {
        if let Some(label) = self.working {
            label
        } else if self.conversation.is_breakout() {
            "Breakout agent is working…"
        } else {
            "Project manager is working…"
        }
    }

    fn extras(&self, _: &ApiClient, view: &ChatPage) -> ApiResult<Extras> {
        // A fetch or command the agent asked to run waits on an approval card
        // pinned above the composer, as in a design or engineering chat.
        let approvals = open_approvals(&view.entries, view.turn.as_ref());
        Ok(Extras {
            locked: self.conversation.is_external(),
            open_decisions: open_decisions(&view.entries)
                .into_iter()
                .chain(approval_ids(&approvals))
                .collect(),
            pinned: approvals,
            ..Default::default()
        })
    }

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        // Enter while the PM works queues; ⌘↵ steers the running turn.
        let mode = if request.mode.interrupts() {
            DeliveryMode::Steer
        } else {
            DeliveryMode::Queue
        };
        let mut body = message_body_with_mode(
            &request.text,
            &request.request_key,
            request.harness.adapter.as_deref(),
            request.harness.profile_id.as_deref(),
            request.harness.model.as_deref(),
            mode,
        );
        body["attachments"] = autopilot_shared::attachments::payload(&request.attachments);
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

    fn decide(
        &self,
        client: &ApiClient,
        target: &str,
        decision: &str,
        _: &RequestFields,
    ) -> Outcome {
        // A PM's fetch or a canvas agent's command waits on an approval card, decided like a workstream's.
        if target.starts_with("apv_") {
            if let Some(command) = approval_command(target, decision) {
                return command.run(client).map(|_| None);
            }
        }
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

    fn save_config(
        &self,
        client: &ApiClient,
        request_id: &str,
        value: &str,
        scope: ConfigurationScope,
    ) -> Outcome {
        run_command(
            client,
            "config.value.save",
            save_payload(request_id, value, scope),
            "Could not store the value.",
        )
        .map(|_| None)
    }

    fn revoke_config(&self, client: &ApiClient, request_id: &str) -> Outcome {
        run_command(
            client,
            "config.value.revoke",
            revoke_payload(request_id),
            "Could not revoke the value.",
        )
        .map(|_| None)
    }

    fn changed(&self, message: &StreamMessage) -> bool {
        match message {
            StreamMessage::Chat { surface, id, .. } => {
                *id == self.conversation.id && matches!(surface.as_str(), "planning" | "breakout" | "canvas")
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
            Some(
                PlanningTarget::Breakout { .. }
                    | PlanningTarget::WorkingSession { .. }
                    | PlanningTarget::Memory { .. }
            )
        )
    }
}
