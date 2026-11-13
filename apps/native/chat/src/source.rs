//! Where a chat's transcript comes from and where its writes go.
//!
//! A feature plugs a chat in by implementing [`ChatSource`] on an entity: it
//! owns the data (events, a `/api/chat` view…), keeps a [`ChatViewModel`]
//! up to date and calls `cx.notify()`, and performs sends and decisions with
//! the surface's own commands. The chat view renders the model and tracks the
//! request state; it never assumes a write succeeded.

use crate::keymap::SendMode;
use crate::write::Outcome;
use autopilot_shared::api::Harness;
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::{ChatEntry, ChatSpec, ChatTurnState, ComposerSpec};
use autopilot_shared::projects::harness::{
    model_options, model_support, normalize_model, ModelOption, ModelSupport,
    HARNESS_DEFAULT_MODEL,
};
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

/// One row of the harness picker. A saved adapter the live list no longer
/// reports stays selectable as an explicit `(offline)` row, never silently
/// swapped for another harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessEntry {
    pub adapter: String,
    pub name: String,
    pub offline: bool,
}

/// The harnesses a chat's next turn may use, for the composer's picker, plus
/// the model chosen on that harness.
///
/// The models are the live catalog the control plane reported for each
/// harness. An unavailable saved model remains selected and is explained by
/// [`HarnessChoice::blocking_error`], so a send cannot claim it will run.
#[derive(Debug, Clone, Default)]
pub struct HarnessChoice {
    /// The ready harnesses, in catalog order, each once per adapter.
    pub options: Vec<Harness>,
    /// The chosen adapter; empty means the surface's default.
    pub selected: String,
    /// The chosen model id, normalized for `selected`; empty means no explicit
    /// choice and the harness default applies.
    pub model: String,
}

impl HarnessChoice {
    /// The picker rows: the project default first, then each ready harness,
    /// then a saved adapter that is no longer reported.
    pub fn entries(&self) -> Vec<HarnessEntry> {
        let mut entries = vec![HarnessEntry {
            adapter: String::new(),
            name: "Project default".to_owned(),
            offline: false,
        }];
        for harness in &self.options {
            let Some(adapter) = harness.adapter.as_deref().filter(|a| !a.is_empty()) else {
                continue;
            };
            if entries.iter().any(|entry| entry.adapter == adapter) {
                continue;
            }
            entries.push(HarnessEntry {
                adapter: adapter.to_owned(),
                name: if harness.name.is_empty() {
                    adapter.to_owned()
                } else {
                    harness.name.clone()
                },
                offline: false,
            });
        }
        if !self.selected.is_empty() && !entries.iter().any(|e| e.adapter == self.selected) {
            let name = self
                .selected_harness()
                .map(|harness| harness.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| self.selected.clone());
            entries.push(HarnessEntry {
                adapter: self.selected.clone(),
                name: format!("{name} (offline)"),
                offline: true,
            });
        }
        entries
    }

    /// The picker labels, for tests and accessibility descriptions.
    pub fn labels(&self) -> Vec<String> {
        self.entries().into_iter().map(|entry| entry.name).collect()
    }

    pub fn selected_index(&self) -> usize {
        self.entries()
            .iter()
            .position(|entry| entry.adapter == self.selected)
            .unwrap_or(0)
    }

    /// The adapter at picker index `ix`; `""` for the default.
    pub fn adapter_at(&self, ix: usize) -> String {
        self.entries()
            .get(ix)
            .map(|entry| entry.adapter.clone())
            .unwrap_or_default()
    }

    pub fn selected_harness(&self) -> Option<&Harness> {
        self.options.iter().find(|harness| {
            !self.selected.is_empty()
                && harness.adapter.as_deref() == Some(self.selected.as_str())
        })
    }

    /// The harness shown on the trigger; the saved adapter when it is offline.
    pub fn harness_label(&self) -> String {
        if self.selected.is_empty() {
            return "Project default".to_owned();
        }
        self.entries()
            .into_iter()
            .find(|entry| entry.adapter == self.selected)
            .map(|entry| entry.name)
            .unwrap_or_else(|| self.selected.clone())
    }

    /// The model shown on the trigger. An empty choice is the harness default,
    /// not "no model", because a selected harness always runs on something.
    pub fn model_label(&self) -> String {
        match normalize_model(&self.model, &self.selected) {
            None => "Harness default".to_owned(),
            Some(model) if model == HARNESS_DEFAULT_MODEL => "Harness default".to_owned(),
            Some(model) => model,
        }
    }

    /// The picker values for the selected harness: harness default, the live
    /// models, and an unsupported saved model kept in the list.
    pub fn model_options(&self) -> Vec<ModelOption> {
        let Some(harness) = self.selected_harness() else {
            return Vec::new();
        };
        model_options(harness, &self.model)
            .into_iter()
            .filter(|option| !option.value.is_empty())
            .collect()
    }

    /// Whether the selected model is still offered by the live catalog.
    pub fn model_support(&self) -> ModelSupport {
        let Some(harness) = self.selected_harness() else {
            return if self.model.trim().is_empty() {
                ModelSupport::Unset
            } else {
                ModelSupport::Unknown(
                    "Choose a harness before choosing one of its models.".to_owned(),
                )
            };
        };
        let model = if self.model.trim().is_empty() {
            HARNESS_DEFAULT_MODEL
        } else {
            self.model.as_str()
        };
        model_support(
            harness.adapter.as_deref().unwrap_or(""),
            model,
            harness.models.as_ref(),
        )
    }

    /// A saved model the live list no longer reports. The composer keeps it
    /// visible and refuses to send instead of substituting another value.
    pub fn blocking_error(&self) -> Option<String> {
        match self.model_support() {
            ModelSupport::Unsupported(message) => Some(message),
            _ => None,
        }
    }

    /// A model that cannot be verified because the catalog was unavailable.
    /// This is a warning, not a refusal: a provider outage must not block a
    /// saved choice.
    pub fn advisory(&self) -> Option<String> {
        match self.model_support() {
            ModelSupport::Unknown(message) => Some(message),
            _ => None,
        }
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

    /// The harness picker's options, where the composer shows one. A surface
    /// that keeps its harness still returns the effective one, so the shared
    /// composer can show it disabled rather than dropping the control.
    fn harness(&self) -> Option<HarnessChoice> {
        None
    }

    /// Use `adapter` (`""` for the default) and `model` (`""` for the harness
    /// default) for the next turn. Both are stored together so a new harness
    /// never inherits the old harness's model by accident.
    fn pick_harness(&mut self, _adapter: String, _cx: &mut Context<Self>) {}

    fn pick_model(&mut self, _model: String, _cx: &mut Context<Self>) {}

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
    use autopilot_shared::api::{HarnessModel, ModelCatalog};

    fn harness(adapter: &str, name: &str, models: &[&str]) -> Harness {
        Harness {
            id: format!("{adapter}-id"),
            name: name.into(),
            adapter: Some(adapter.into()),
            status: "ready".into(),
            models: Some(ModelCatalog {
                status: "ok".into(),
                models: models
                    .iter()
                    .map(|id| HarnessModel {
                        id: (*id).into(),
                        label: (*id).into(),
                        default: false,
                    })
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn the_harness_picker_lists_the_default_first_and_keeps_an_offline_choice() {
        let choice = HarnessChoice {
            options: vec![
                harness("codex", "Codex", &["gpt-5"]),
                harness("claude", "Claude Code", &["opus", "sonnet"]),
            ],
            selected: "claude".into(),
            model: "opus".into(),
        };
        assert_eq!(
            choice.labels(),
            ["Project default", "Codex", "Claude Code"]
        );
        assert_eq!(choice.selected_index(), 2);
        assert_eq!(choice.adapter_at(1), "codex");
        assert_eq!(choice.adapter_at(0), "");
        assert_eq!(choice.adapter_at(9), "");
        assert_eq!(choice.harness_label(), "Claude Code");
        assert_eq!(choice.model_label(), "opus");

        let gone = HarnessChoice {
            selected: "opencode".into(),
            ..choice
        };
        assert_eq!(gone.selected_index(), 3);
        assert!(gone.labels().last().unwrap().contains("offline"));
    }

    #[test]
    fn the_model_menu_is_the_live_list_and_never_invents_a_value() {
        let choice = HarnessChoice {
            options: vec![harness("claude", "Claude Code", &["opus", "sonnet"])],
            selected: "claude".into(),
            model: String::new(),
        };
        let values: Vec<String> = choice
            .model_options()
            .into_iter()
            .map(|option| option.value)
            .collect();
        assert_eq!(values, ["default", "opus", "sonnet"]);
        assert_eq!(choice.model_label(), "Harness default");
        assert_eq!(choice.model_support(), ModelSupport::Default);
        assert_eq!(choice.blocking_error(), None);
    }

    #[test]
    fn a_saved_model_the_live_list_dropped_is_kept_and_blocks_the_send() {
        let mut choice = HarnessChoice {
            options: vec![harness("claude", "Claude Code", &["opus", "sonnet"])],
            selected: "claude".into(),
            model: "haiku".into(),
        };
        assert_eq!(choice.model_label(), "haiku");
        let values: Vec<String> = choice
            .model_options()
            .into_iter()
            .map(|option| option.value)
            .collect();
        assert_eq!(values, ["haiku", "default", "opus", "sonnet"]);
        assert!(choice
            .blocking_error()
            .unwrap()
            .contains("\"haiku\" is not currently reported"));
        // The same choice becomes valid once it is picked explicitly.
        choice.model = "sonnet".into();
        assert_eq!(choice.blocking_error(), None);
    }

    #[test]
    fn an_unavailable_catalog_warns_but_does_not_block() {
        let mut harness = harness("claude", "Claude Code", &[]);
        harness.models = None;
        let choice = HarnessChoice {
            options: vec![harness],
            selected: "claude".into(),
            model: "opus".into(),
        };
        assert!(choice.advisory().unwrap().contains("could not be checked"));
        assert_eq!(choice.blocking_error(), None);
    }
}
