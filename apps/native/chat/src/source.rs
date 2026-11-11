//! Where a chat's transcript comes from and where its writes go.
//!
//! A feature plugs a chat in by implementing [`ChatSource`] on an entity: it
//! owns the data (events, a `/api/chat` view…), keeps a [`ChatViewModel`]
//! up to date and calls `cx.notify()`, and performs sends and decisions with
//! the surface's own commands. The chat view renders the model and tracks the
//! request state; it never assumes a write succeeded.

use crate::keymap::SendMode;
use crate::write::Outcome;
use autopilot_shared::chat::{ChatEntry, ChatSpec, ChatTurnState, ComposerSpec};
use gpui::{Context, Task};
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
    pub error: Option<String>,
    /// Targets (approval ids, run ids) still waiting for a decision.
    pub open_decisions: HashSet<String>,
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

    fn send(&mut self, text: String, mode: SendMode, cx: &mut Context<Self>) -> Task<Outcome>;

    /// Stop the running turn, where the spec has a Stop control.
    fn stop(&mut self, _cx: &mut Context<Self>) -> Option<Task<Outcome>> {
        None
    }

    /// Resolve `target` (an approval, a failed run…) with `decision`, one of
    /// the decisions its widget offers (`approve`, `deny`, `retry`…).
    fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) -> Task<Outcome>;

    fn load_older(&mut self, cx: &mut Context<Self>);
}
