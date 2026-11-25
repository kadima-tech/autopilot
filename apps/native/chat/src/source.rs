//! Where a chat's transcript comes from and where its writes go.
//!
//! A feature plugs a chat in by implementing [`ChatSource`] on an entity: it
//! owns the data (events, a `/api/chat` view…), keeps a [`ChatViewModel`]
//! up to date and calls `cx.notify()`, and performs sends and decisions with
//! the surface's own commands. The chat view renders the model and tracks the
//! request state; it never assumes a write succeeded.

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

/// What the chat shows right now.
#[derive(Debug, Clone, Default)]
pub struct ChatViewModel {
    /// The transcript, oldest first.
    pub entries: Vec<ChatEntry>,
    /// Entries kept in view between the transcript and the composer, such as
    /// open approvals and questions.
    pub pinned: Vec<ChatEntry>,
    pub turn: Option<ChatTurnState>,
    /// The chat takes no messages (an archived workstream).
    pub locked: bool,
    pub has_older: bool,
    /// The first page, or an older one, is loading.
    pub loading: bool,
    /// The transcript on show is what was kept from an earlier read and the
    /// request for fresh content has not answered yet.
    pub refreshing: bool,
    pub error: Option<String>,
    /// Targets (approval ids, run ids) still waiting for a decision.
    pub open_decisions: HashSet<String>,
    /// Where the latest turn stands, under the transcript.
    pub turn_status: Option<TurnStatus>,
    /// What the running turn is doing, under the transcript.
    pub status: Option<String>,
    /// Why the last turn failed, under the transcript.
    pub turn_error: Option<String>,
    /// Messages sent while a turn ran, not yet delivered, in delivery order.
    pub pending: Vec<PendingMessage>,
    /// Why the pending messages are not moving (`held_line`), if they are not.
    pub held: Option<String>,
}

/// The composer's harness picker for this chat: what it shows, and why it
/// is fixed where the surface keeps its harness.
#[derive(Debug, Clone)]
pub struct HarnessChoice {
    pub view: PickerView,
    pub fixed: Option<String>,
}

impl HarnessChoice {
    /// A saved model the live list no longer reports. The composer keeps it
    /// visible and refuses to send instead of substituting another value.
    pub fn blocking_error(&self) -> Option<String> {
        self.fixed
            .is_none()
            .then(|| self.view.blocking.clone())
            .flatten()
    }

    /// A model that cannot be verified because the catalog was unavailable.
    /// A warning, not a refusal: a provider outage must not block a choice.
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

    /// The chat's spec, when the surface has one. Carried for display; the
    /// harness, tools and prompt parts are applied server-side.
    fn spec(&self) -> Option<&ChatSpec> {
        None
    }

    fn composer(&self) -> &ComposerSpec;

    /// The conversation this chat is, so its unsent composer text is kept
    /// across screen switches. `None` keeps no draft (a fixture).
    fn draft_key(&self) -> Option<ChatRef> {
        None
    }

    /// The harness picker, where the composer shows one. A surface that keeps
    /// its harness still returns the effective one, fixed, so the composer
    /// shows it disabled rather than dropping the control.
    fn harness(&self, _cx: &App) -> Option<HarnessChoice> {
        None
    }

    /// The project whose tool auto-approve the composer toggles; none hides
    /// the toggle.
    fn project_id(&self) -> Option<String> {
        None
    }

    /// Whether the chat's project auto-approves tool calls, where the
    /// composer offers the toggle.
    fn auto_approve(&self, cx: &App) -> Option<bool> {
        let id = self.project_id()?;
        let catalog = harness_picker::catalog(cx)?;
        let catalog = catalog.read(cx);
        catalog.knows_project(&id).then(|| catalog.policy(Some(&id)).auto_approve_tools)
    }

    fn set_auto_approve(&mut self, on: bool, cx: &mut Context<Self>) {
        let (Some(id), Some(catalog)) = (self.project_id(), harness_picker::catalog(cx)) else {
            return;
        };
        catalog.update(cx, |catalog, cx| catalog.set_auto_approve(&id, on, cx));
    }

    /// Use another harness instance for the next turn; its model resets
    /// (`HarnessSelection::choose`).
    fn pick_instance(&mut self, _choice: InstanceChoice, _cx: &mut Context<Self>) {}

    fn pick_model(&mut self, _model: String, _cx: &mut Context<Self>) {}

    /// The harness, model and account the composer has selected for the
    /// next turn, for work another surface starts on the user's behalf; or
    /// the sentence that blocks it. Nothing chosen leaves routing to decide.
    fn selected_harness(&self, _cx: &App) -> Result<RequestFields, String> {
        Ok(RequestFields::default())
    }

    /// Send the draft. `attachments` is empty unless the composer spec
    /// allows images; a surface that takes none ignores it.
    fn send(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        mode: SendMode,
        cx: &mut Context<Self>,
    ) -> Task<Outcome>;

    /// Stop the running turn, where the spec has a Stop control.
    fn stop(&mut self, _cx: &mut Context<Self>) -> Option<Task<Outcome>> {
        None
    }

    /// Resolve `target` (an approval, a failed run…) with `decision`, one of
    /// the decisions its widget offers (`approve`, `deny`, `retry`…).
    fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) -> Task<Outcome>;

    /// Store a value entered in the protected reply. The surface's backend
    /// sends it straight to the control plane; the value is never put in the
    /// transcript or the model context.
    fn save_config(
        &mut self,
        _request_id: &str,
        _value: String,
        _scope: ConfigurationScope,
        _cx: &mut Context<Self>,
    ) -> Task<Outcome> {
        Task::ready(Err("This chat cannot store configuration.".to_owned()))
    }

    /// Delete a stored value and let the transcript report the missing state.
    fn revoke_config(&mut self, _request_id: &str, _cx: &mut Context<Self>) -> Task<Outcome> {
        Task::ready(Err("This chat cannot revoke configuration.".to_owned()))
    }

    /// Edit, switch, remove or deliver a pending message. Only a surface
    /// whose server keeps pending messages has any to act on.
    fn pending(&mut self, _action: PendingAction, _cx: &mut Context<Self>) -> Task<Outcome> {
        Task::ready(Err("This chat has no pending messages.".to_owned()))
    }

    fn load_older(&mut self, cx: &mut Context<Self>);

    /// Read the newest page again after a load that failed.
    fn reload(&mut self, _cx: &mut Context<Self>) {}
}
