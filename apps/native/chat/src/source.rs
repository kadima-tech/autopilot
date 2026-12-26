use crate::keymap::SendMode;
use crate::write::Outcome;
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::{
    ChatEntry, ChatRef, ChatSpec, ChatTurnState, ComposerSpec, ConfigurationScope, PendingAction,
    PendingMessage, TurnStatus,
};
use autopilot_shared::harness::{InstanceChoice, PickerView, RequestFields};
use autopilot_ui::harness_picker;
use gpui::{App, Context, Task};
use std::collections::HashSet;

#[derive(Debug, Clone, Default)]
pub struct ChatViewModel {
    pub entries: Vec<ChatEntry>,
    pub pinned: Vec<ChatEntry>,
    pub turn: Option<ChatTurnState>,
    pub locked: bool,
    pub has_older: bool,
    pub loading: bool,
    pub refreshing: bool,
    pub error: Option<String>,
    pub open_decisions: HashSet<String>,
    pub turn_status: Option<TurnStatus>,
    pub status: Option<String>,
    pub turn_error: Option<String>,
    pub pending: Vec<PendingMessage>,
    pub held: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HarnessChoice {
    pub view: PickerView,
    pub fixed: Option<String>,
}

impl HarnessChoice {
    pub fn blocking_error(&self) -> Option<String> {
        self.fixed
            .is_none()
            .then(|| self.view.blocking.clone())
            .flatten()
    }

    pub fn advisory(&self) -> Option<String> {
        self.fixed
            .is_none()
            .then(|| self.view.advisory.clone())
            .flatten()
    }
}

impl ChatViewModel {
    pub fn running(&self) -> bool {
        self.turn.as_ref().is_some_and(ChatTurnState::is_active)
    }
}

pub trait ChatSource: Sized + 'static {
    fn view(&self) -> &ChatViewModel;

    fn spec(&self) -> Option<&ChatSpec> {
        None
    }

    fn composer(&self) -> &ComposerSpec;

    fn draft_key(&self) -> Option<ChatRef> {
        None
    }

    /// A message goes to another conversation and never shows in this one.
    fn sends_elsewhere(&self) -> bool {
        false
    }

    fn harness(&self, _cx: &App) -> Option<HarnessChoice> {
        None
    }

    fn project_id(&self) -> Option<String> {
        None
    }

    fn auto_approve(&self, cx: &App) -> Option<bool> {
        let id = self.project_id()?;
        let catalog = harness_picker::catalog(cx)?;
        let catalog = catalog.read(cx);
        let policy = catalog.knows_project(&id).then(|| catalog.policy(Some(&id)))?;
        policy.guardrails.then_some(policy.auto_approve_tools)
    }

    fn set_auto_approve(&mut self, on: bool, cx: &mut Context<Self>) {
        let (Some(id), Some(catalog)) = (self.project_id(), harness_picker::catalog(cx)) else {
            return;
        };
        catalog.update(cx, |catalog, cx| catalog.set_auto_approve(&id, on, cx));
    }

    fn pick_instance(&mut self, _choice: InstanceChoice, _cx: &mut Context<Self>) {}

    fn pick_model(&mut self, _model: String, _cx: &mut Context<Self>) {}

    fn selected_harness(&self, _cx: &App) -> Result<RequestFields, String> {
        Ok(RequestFields::default())
    }

    fn send(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        mode: SendMode,
        cx: &mut Context<Self>,
    ) -> Task<Outcome>;

    fn stop(&mut self, _cx: &mut Context<Self>) -> Option<Task<Outcome>> {
        None
    }

    fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) -> Task<Outcome>;

    fn save_config(
        &mut self,
        _request_id: &str,
        _value: String,
        _scope: ConfigurationScope,
        _cx: &mut Context<Self>,
    ) -> Task<Outcome> {
        Task::ready(Err("This chat cannot store configuration.".to_owned()))
    }

    fn revoke_config(&mut self, _request_id: &str, _cx: &mut Context<Self>) -> Task<Outcome> {
        Task::ready(Err("This chat cannot revoke configuration.".to_owned()))
    }

    fn pending(&mut self, _action: PendingAction, _cx: &mut Context<Self>) -> Task<Outcome> {
        Task::ready(Err("This chat has no pending messages.".to_owned()))
    }

    fn load_older(&mut self, cx: &mut Context<Self>);

    fn reload(&mut self, _cx: &mut Context<Self>) {}
}
