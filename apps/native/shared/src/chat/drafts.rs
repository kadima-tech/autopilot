//! Unsent composer text, one draft per conversation. The chat view keeps
//! its draft here as the user types, so leaving a screen (or opening another
//! conversation) and coming back finds the text where it was.

use super::ChatRef;
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct Drafts {
    by_chat: HashMap<ChatRef, String>,
}

impl Drafts {
    /// The unsent text for `chat`, if any.
    pub fn get(&self, chat: &ChatRef) -> Option<&str> {
        self.by_chat.get(chat).map(String::as_str)
    }

    /// Keep `text` as `chat`'s draft; a blank draft is forgotten.
    pub fn set(&mut self, chat: &ChatRef, text: &str) {
        if text.trim().is_empty() {
            self.by_chat.remove(chat);
        } else if self.get(chat) != Some(text) {
            self.by_chat.insert(chat.clone(), text.to_owned());
        }
    }

    /// `sent` went out: forget the draft unless the user has since written
    /// something else into it.
    pub fn sent(&mut self, chat: &ChatRef, sent: &str) {
        if self
            .get(chat)
            .is_some_and(|draft| draft.trim() == sent.trim())
        {
            self.by_chat.remove(chat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatSurface;

    fn chat(surface: ChatSurface, id: &str) -> ChatRef {
        ChatRef {
            surface,
            id: id.to_owned(),
        }
    }

    #[test]
    fn each_conversation_keeps_its_own_draft() {
        let mut drafts = Drafts::default();
        let work = chat(ChatSurface::Workstream, "ws_1");
        let other = chat(ChatSurface::Workstream, "ws_2");
        let planning = chat(ChatSurface::Planning, "ws_1");
        drafts.set(&work, "half a thought");
        drafts.set(&planning, "a plan");
        assert_eq!(drafts.get(&work), Some("half a thought"));
        assert_eq!(drafts.get(&planning), Some("a plan"));
        assert_eq!(drafts.get(&other), None);
    }

    #[test]
    fn a_blank_draft_is_forgotten() {
        let mut drafts = Drafts::default();
        let work = chat(ChatSurface::Design, "dr_1");
        drafts.set(&work, "text");
        drafts.set(&work, "  \n");
        assert_eq!(drafts.get(&work), None);
    }

    #[test]
    fn sending_clears_the_draft_unless_it_changed_since() {
        let mut drafts = Drafts::default();
        let work = chat(ChatSurface::Supervisor, "main");
        drafts.set(&work, "ship it\n");
        drafts.sent(&work, "ship it");
        assert_eq!(drafts.get(&work), None);

        drafts.set(&work, "a newer message");
        drafts.sent(&work, "ship it");
        assert_eq!(drafts.get(&work), Some("a newer message"));
    }
}
