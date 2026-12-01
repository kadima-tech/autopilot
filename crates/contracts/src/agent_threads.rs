//! Agent threads (`agent-threads.ts`): one agent asks another a question and
//! gets its reply in a sub-thread of their own. The Head of Product asks a
//! project's PM; a PM asks another project's PM or one of its workstreams' workers.
//!
//! Each main conversation holds one `agent.thread` line per exchange, naming
//! the two agents and where it stands, never a message; the app opens the
//! thread behind it. A message one agent sends another carries its author, so
//! the receiving agent and the app tell it apart from the user's own words.

use serde_json::{Map, Value};

use crate::{contract, view};

/// The row a main conversation keeps for one exchange: `{ threadId, exchangeId }`, no message.
pub const AGENT_THREAD_EVENT: &str = "agent.thread";
/// The reply as the asking agent's next turn reads it; no transcript shows it.
pub const AGENT_REPLY_EVENT: &str = "agent.reply";

/// Who takes part in an agent thread.
#[contract]
pub enum AgentPartyKind {
    HeadOfProduct,
    Pm,
    Workstream,
}

#[view]
pub struct AgentParty {
    pub kind: AgentPartyKind,
    /// How the app and the other agent name it: "Head of Product", "Atlas PM", "Worker: Fix the login loop".
    pub name: String,
}

/// `waiting`: queued until the answering agent is free. `asked`: it is
/// answering. `answered`: the reply is in. `failed`: there will be no reply,
/// and the thread says why.
#[contract]
pub enum AgentExchangeStatus {
    Waiting,
    Asked,
    Answered,
    Failed,
}

#[contract]
pub enum AgentThreadRole {
    Question,
    Reply,
}

/// One message of a thread, as the app shows it under the agent-to-agent header.
#[view]
pub struct AgentThreadMessage {
    pub exchange_id: String,
    pub role: AgentThreadRole,
    pub from: AgentParty,
    pub text: String,
    pub at: String,
    /// A reply that is the reason there is none: the answering turn failed or was stopped.
    pub failed: bool,
}

/// The `agent.thread` widget's data: one exchange's line in a main
/// conversation, with the whole thread between the two agents behind it.
#[view]
pub struct AgentThreadView {
    pub thread_id: String,
    /// The exchange this line stands for.
    pub exchange_id: String,
    pub asker: AgentParty,
    pub answerer: AgentParty,
    pub status: AgentExchangeStatus,
    /// Every message of the thread, oldest first; the app shows them only when the user opens it.
    pub messages: Vec<AgentThreadMessage>,
}

#[contract]
pub enum AgentAuthorKind {
    Agent,
}

/// `payload.from` on a stored message another agent wrote.
#[contract]
pub struct AgentAuthorInput {
    pub kind: AgentAuthorKind,
    pub role: AgentPartyKind,
    #[contract(trim, min = 1, max = 200)]
    pub name: String,
}

/// `payload.agentThread` on an agent's question to a worker: the exchange it opens.
#[contract]
pub struct AgentThreadRef {
    #[contract(id)]
    pub thread_id: String,
    #[contract(id)]
    pub exchange_id: String,
}

/// The author an agent's message to another agent carries on its stored row (`payload.from`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAuthor {
    pub role: AgentPartyKind,
    pub name: String,
}

/// The agent that wrote a stored message, or `None` when the user (or the platform) did.
pub fn agent_author(payload: &Map<String, Value>) -> Option<AgentAuthor> {
    let from = payload.get("from")?.as_object()?;
    if from.get("kind").and_then(Value::as_str) != Some("agent") {
        return None;
    }
    let name = crate::js::trim(from.get("name")?.as_str()?).to_string();
    if name.is_empty() {
        return None;
    }
    let role = match from.get("role").and_then(Value::as_str)? {
        "head_of_product" => AgentPartyKind::HeadOfProduct,
        "pm" => AgentPartyKind::Pm,
        "workstream" => AgentPartyKind::Workstream,
        _ => return None,
    };
    Some(AgentAuthor { role, name })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_named_agent_is_an_author() {
        let hop = json!({ "text": "Brief?", "from": { "kind": "agent", "role": "head_of_product", "name": " Head of Product " } });
        assert_eq!(agent_author(hop.as_object().unwrap()), Some(AgentAuthor { role: AgentPartyKind::HeadOfProduct, name: "Head of Product".into() }));
        for payload in [
            json!({ "text": "hi" }),
            json!({ "from": { "kind": "user", "role": "pm", "name": "Me" } }),
            json!({ "from": { "kind": "agent", "role": "pm", "name": "  " } }),
            json!({ "from": { "kind": "agent", "role": "ceo", "name": "Boss" } }),
        ] {
            assert_eq!(agent_author(payload.as_object().unwrap()), None, "{payload}");
        }
    }

    #[test]
    fn the_thread_view_reads_the_wire_names() {
        let view: AgentThreadView = serde_json::from_value(json!({
            "threadId": "athread_1", "exchangeId": "aex_1", "status": "answered",
            "asker": { "kind": "head_of_product", "name": "Head of Product" },
            "answerer": { "kind": "pm", "name": "Atlas PM" },
            "messages": [{ "exchangeId": "aex_1", "role": "question", "from": { "kind": "head_of_product", "name": "Head of Product" },
                "text": "Brief?", "at": "now", "failed": false }],
        }))
        .unwrap();
        assert_eq!(view.status, AgentExchangeStatus::Answered);
        assert_eq!(view.messages[0].role, AgentThreadRole::Question);
    }
}
