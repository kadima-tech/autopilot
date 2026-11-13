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
    /// What the running turn is doing, under the transcript.
    pub status: Option<String>,
    /// Why the last turn failed, under the transcript.
    pub turn_error: Option<String>,
}

/// The harnesses a chat's next turn may use, for the composer's picker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessChoice {
    /// `(adapter, name)` of each ready harness.
    pub options: Vec<(String, String)>,
    /// The chosen adapter; empty means the surface's default.
    pub selected: String,
}

impl HarnessChoice {
    /// The picker's labels: the default first, then each harness.
    pub fn labels(&self) -> Vec<String> {
        std::iter::once("Project default".to_owned())
            .chain(self.options.iter().map(|(_, name)| name.clone()))
            .collect()
    }

    pub fn selected_index(&self) -> usize {
        self.options
            .iter()
            .position(|(adapter, _)| *adapter == self.selected)
            .map_or(0, |ix| ix + 1)
    }

    /// The adapter at picker index `ix`; `""` for the default.
    pub fn adapter_at(&self, ix: usize) -> String {
        ix.checked_sub(1)
            .and_then(|ix| self.options.get(ix))
            .map(|(adapter, _)| adapter.clone())
            .unwrap_or_default()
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

    /// The harness picker's options, where the composer spec shows one.
    fn harness(&self) -> Option<HarnessChoice> {
        None
    }

    /// Use `adapter` (`""` for the default) for the next turn.
    fn pick_harness(&mut self, _adapter: String, _cx: &mut Context<Self>) {}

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

    fn load_older(&mut self, cx: &mut Context<Self>);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_harness_picker_lists_the_default_first() {
        let choice = HarnessChoice {
            options: vec![
                ("codex".into(), "Codex".into()),
                ("claude".into(), "Claude Code".into()),
            ],
            selected: "claude".into(),
        };
        assert_eq!(choice.labels(), ["Project default", "Codex", "Claude Code"]);
        assert_eq!(choice.selected_index(), 2);
        assert_eq!(choice.adapter_at(1), "codex");
        assert_eq!(choice.adapter_at(0), "");
        assert_eq!(choice.adapter_at(9), "");
        let gone = HarnessChoice {
            selected: "opencode".into(),
            ..choice
        };
        assert_eq!(gone.selected_index(), 0);
    }
}
