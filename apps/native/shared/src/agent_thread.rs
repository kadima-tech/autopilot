//! How an agent-to-agent exchange reads in the app (`agent_threads` in the
//! contracts). A main conversation shows one line per exchange, naming the two
//! agents and where it stands, never what they said; opening it shows the
//! thread under a header that says it is between agents and names both.

use crate::chat::ChatEntry;
use crate::present::Tone;
pub use autopilot_contracts::agent_threads::{AgentExchangeStatus, AgentThreadMessage, AgentThreadRole, AgentThreadView};

/// The header over an opened thread.
pub const AGENT_THREAD_HEADER: &str = "Agent-to-agent conversation";
/// What the header says about where the thread is kept.
pub const AGENT_THREAD_NOTE: &str = "Hidden from the main conversation. Only the two agents wrote here.";
pub const OPEN_THREAD: &str = "Open thread";
pub const HIDE_THREAD: &str = "Hide thread";

/// The thread behind an `agent.thread` entry, or `None` for one this client cannot read.
pub fn thread_view(entry: &ChatEntry) -> Option<AgentThreadView> {
    serde_json::from_value(entry.widget.as_ref()?.data.clone()).ok()
}

/// The two agents, as the header names them: `Head of Product ↔ Atlas PM`.
pub fn parties(view: &AgentThreadView) -> String {
    format!("{} ↔ {}", view.asker.name, view.answerer.name)
}

/// Where the exchange stands, in a few words.
pub fn state(status: AgentExchangeStatus) -> &'static str {
    match status {
        AgentExchangeStatus::Waiting => "waiting until it is free",
        AgentExchangeStatus::Asked => "waiting for a reply",
        AgentExchangeStatus::Answered => "replied",
        AgentExchangeStatus::Failed => "no reply",
    }
}

pub fn state_tone(status: AgentExchangeStatus) -> Tone {
    match status {
        AgentExchangeStatus::Waiting | AgentExchangeStatus::Asked => Tone::Accent,
        AgentExchangeStatus::Answered => Tone::Faint,
        AgentExchangeStatus::Failed => Tone::Amber,
    }
}

/// The one line a main conversation keeps: `Head of Product asked Atlas PM a question`.
pub fn line(view: &AgentThreadView) -> String {
    format!("{} asked {} a question", view.asker.name, view.answerer.name)
}

/// Who wrote a message of the thread: `ATLAS PM · AGENT`, never `YOU`.
pub fn speaker(message: &AgentThreadMessage) -> String {
    crate::chat::labels::agent_label(&message.from.name)
}

/// The messages of the thread with the one this line stands for marked, oldest first.
pub fn messages(view: &AgentThreadView) -> impl Iterator<Item = (&AgentThreadMessage, bool)> {
    view.messages.iter().map(|message| (message, message.exchange_id == view.exchange_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatEntryKind, ChatRole, ChatWidgetData, WidgetKind};
    use serde_json::json;

    fn entry(data: serde_json::Value) -> ChatEntry {
        ChatEntry {
            key: "line".into(),
            role: ChatRole::System,
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData { kind: WidgetKind::AgentThread, data }),
            ..Default::default()
        }
    }

    fn view() -> serde_json::Value {
        json!({
            "threadId": "athread_1", "exchangeId": "aex_2", "status": "answered",
            "asker": { "kind": "head_of_product", "name": "Head of Product" },
            "answerer": { "kind": "pm", "name": "Atlas PM" },
            "messages": [
                { "exchangeId": "aex_1", "role": "question", "from": { "kind": "head_of_product", "name": "Head of Product" }, "text": "Earlier?", "at": "t1", "failed": false },
                { "exchangeId": "aex_2", "role": "question", "from": { "kind": "head_of_product", "name": "Head of Product" }, "text": "Brief?", "at": "t2", "failed": false },
                { "exchangeId": "aex_2", "role": "reply", "from": { "kind": "pm", "name": "Atlas PM" }, "text": "Keep the return URL.", "at": "t3", "failed": false },
            ],
        })
    }

    #[test]
    fn the_line_names_both_agents_and_says_nothing_they_wrote() {
        let view = thread_view(&entry(view())).unwrap();
        assert_eq!(line(&view), "Head of Product asked Atlas PM a question");
        assert_eq!(parties(&view), "Head of Product ↔ Atlas PM");
        assert_eq!(state(view.status), "replied");
        assert!(!line(&view).contains("Brief?"));
    }

    #[test]
    fn the_thread_marks_this_exchange_and_names_each_agent() {
        let view = thread_view(&entry(view())).unwrap();
        let marked: Vec<_> = messages(&view).map(|(message, current)| (message.text.as_str(), current)).collect();
        assert_eq!(marked, [("Earlier?", false), ("Brief?", true), ("Keep the return URL.", true)]);
        assert_eq!(speaker(&view.messages[2]), "ATLAS PM · AGENT");
    }

    #[test]
    fn a_line_this_client_cannot_read_has_no_view() {
        assert!(thread_view(&entry(json!({ "threadId": "athread_1" }))).is_none());
    }
}
