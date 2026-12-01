//! Who is speaking: the small label above a prompt and above the first
//! answer of each stretch of agent work.

use super::{ChatEntry, ChatEntryKind, ChatRole};
use std::collections::HashSet;

pub const YOU: &str = "YOU";
pub const CURRENT_REQUEST: &str = "YOU · CURRENT REQUEST";
pub const ASSISTANT: &str = "ASSISTANT";

/// Another agent's message, by its name: `HEAD OF PRODUCT · AGENT`. It is
/// never labelled as the user's.
pub fn agent_label(name: &str) -> String {
    format!("{} · AGENT", name.to_uppercase())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleLabels {
    current_request: Option<String>,
    answers: HashSet<String>,
}

impl RoleLabels {
    /// The newest prompt is the current request. An answer is labelled once
    /// per stretch of agent entries, so a turn that alternates prose and
    /// activity names the assistant only where it starts speaking.
    pub fn of(entries: &[ChatEntry]) -> Self {
        let mut labels = Self::default();
        let mut labelled = false;
        for entry in entries {
            match (entry.role, entry.kind) {
                (ChatRole::Agent, ChatEntryKind::Text) => {
                    if !std::mem::replace(&mut labelled, true) {
                        labels.answers.insert(entry.key.clone());
                    }
                }
                (ChatRole::Agent, _) => {}
                (ChatRole::User, ChatEntryKind::Text) => {
                    labels.current_request = Some(entry.key.clone());
                    labelled = false;
                }
                _ => labelled = false,
            }
        }
        labels
    }

    pub fn label(&self, entry: &ChatEntry) -> Option<String> {
        match (entry.role, entry.kind) {
            (ChatRole::User, ChatEntryKind::Text) => Some(match entry.author.as_deref() {
                Some(author) => agent_label(author),
                None if self.current_request.as_deref() == Some(entry.key.as_str()) => {
                    CURRENT_REQUEST.to_owned()
                }
                None => YOU.to_owned(),
            }),
            (ChatRole::Agent, ChatEntryKind::Text) => self
                .answers
                .contains(&entry.key)
                .then(|| ASSISTANT.to_owned()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, role: ChatRole, kind: ChatEntryKind) -> ChatEntry {
        ChatEntry {
            key: key.into(),
            role,
            kind,
            ..Default::default()
        }
    }

    #[test]
    fn the_newest_prompt_is_the_current_request() {
        let entries = [
            entry("u1", ChatRole::User, ChatEntryKind::Text),
            entry("a1", ChatRole::Agent, ChatEntryKind::Text),
            entry("u2", ChatRole::User, ChatEntryKind::Text),
        ];
        let labels = RoleLabels::of(&entries);
        assert_eq!(labels.label(&entries[0]).as_deref(), Some(YOU));
        assert_eq!(labels.label(&entries[1]).as_deref(), Some(ASSISTANT));
        assert_eq!(labels.label(&entries[2]).as_deref(), Some(CURRENT_REQUEST));
    }

    #[test]
    fn the_assistant_is_named_once_per_stretch_of_its_work() {
        let entries = [
            entry("u1", ChatRole::User, ChatEntryKind::Text),
            entry("act1", ChatRole::Agent, ChatEntryKind::Activity),
            entry("a1", ChatRole::Agent, ChatEntryKind::Text),
            entry("act2", ChatRole::Agent, ChatEntryKind::Activity),
            entry("a2", ChatRole::Agent, ChatEntryKind::Text),
            entry("s1", ChatRole::System, ChatEntryKind::Widget),
            entry("a3", ChatRole::Agent, ChatEntryKind::Text),
        ];
        let labels = RoleLabels::of(&entries);
        assert_eq!(labels.label(&entries[1]), None);
        assert_eq!(labels.label(&entries[2]).as_deref(), Some(ASSISTANT));
        assert_eq!(labels.label(&entries[4]), None);
        assert_eq!(labels.label(&entries[5]), None);
        assert_eq!(labels.label(&entries[6]).as_deref(), Some(ASSISTANT));
    }

    #[test]
    fn another_agents_message_is_labelled_with_its_name_never_as_yours() {
        let mut instruction = entry("u1", ChatRole::User, ChatEntryKind::Text);
        instruction.author = Some("Head of Product".into());
        let entries = [instruction, entry("u2", ChatRole::User, ChatEntryKind::Text)];
        let labels = RoleLabels::of(&entries);
        assert_eq!(labels.label(&entries[0]).as_deref(), Some("HEAD OF PRODUCT · AGENT"));
        assert_eq!(labels.label(&entries[1]).as_deref(), Some(CURRENT_REQUEST));
    }
}
