//! Planning (project-manager and breakout) conversations: the reads the
//! native Planning screen needs beside `/api/chat`, the writes the web's
//! `PlanningWorkspace` makes, and the wording of its cards.
//!
//! The transcript itself is `/api/chat/{planning|breakout}/:id`, already
//! projected by the server; nothing here projects events.

use crate::api::{encode, ApiClient, ApiResult};
use crate::chat::{ChatEntry, ChatSurface, ComposerPlaceholder, ComposerSpec, WidgetKind};
use crate::de;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningConversation {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    /// `pm`, `breakout` or `mcp`; absent means `pm`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
}

impl PlanningConversation {
    pub fn is_breakout(&self) -> bool {
        self.kind == "breakout"
    }

    /// External MCP proposals: an approval surface, not a chat.
    pub fn is_external(&self) -> bool {
        self.kind == "mcp"
    }

    /// The `/api/chat` surface this conversation is stored under.
    pub fn surface(&self) -> ChatSurface {
        if self.is_breakout() {
            ChatSurface::Breakout
        } else {
            ChatSurface::Planning
        }
    }

    /// The history list's wording.
    pub fn label(&self) -> String {
        if self.is_breakout() {
            format!("Breakout · {}", self.title)
        } else {
            self.title.clone()
        }
    }

    pub fn composer(&self) -> ComposerSpec {
        match self.kind.as_str() {
            "breakout" => breakout_composer(),
            "mcp" => external_composer(),
            _ => planning_composer(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningBreakout {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub conversation_id: String,
    #[serde(deserialize_with = "de::string")]
    pub parent_conversation_id: String,
    #[serde(deserialize_with = "de::string")]
    pub parent_conversation_title: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub problem: String,
    /// `open` or `returned`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub summary: Option<String>,
}

/// `GET /api/projects/:id/planning`, the fields the screen lists.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningOverview {
    /// Newest first, as the server orders them.
    #[serde(deserialize_with = "de::vec")]
    pub conversations: Vec<PlanningConversation>,
    #[serde(deserialize_with = "de::vec")]
    pub breakouts: Vec<PlanningBreakout>,
    pub settings: Value,
}

impl PlanningOverview {
    /// The web's autonomy wording for the header.
    pub fn autonomy_label(&self) -> &'static str {
        match self.settings.get("autonomy").and_then(Value::as_str) {
            Some("board") => "Manage board",
            Some("delegate") => "Delegate within limits",
            Some("review") => "Review changes",
            _ => "Project settings",
        }
    }
}

/// The web's `PLANNING_COMPOSER`: Stop and a harness picker, no queue or
/// interrupt.
pub fn planning_composer() -> ComposerSpec {
    ComposerSpec {
        attachments: false,
        queue_while_running: false,
        interrupt: false,
        stop: true,
        harness_picker: true,
        placeholder: same_placeholder("Message the project manager…"),
    }
}

/// The web's `BREAKOUT_COMPOSER`.
pub fn breakout_composer() -> ComposerSpec {
    ComposerSpec {
        placeholder: same_placeholder("Message the breakout agent…"),
        ..planning_composer()
    }
}

/// An MCP conversation takes no messages; the web says so in the composer.
pub fn external_composer() -> ComposerSpec {
    ComposerSpec {
        stop: false,
        harness_picker: false,
        placeholder: same_placeholder(
            "External MCP proposals appear here for approval. Use a project-manager conversation to chat.",
        ),
        ..planning_composer()
    }
}

fn same_placeholder(text: &str) -> ComposerPlaceholder {
    ComposerPlaceholder {
        idle: text.to_owned(),
        running: text.to_owned(),
        locked: text.to_owned(),
    }
}

pub const APPLY: &str = "apply";
pub const DISMISS: &str = "dismiss";
pub const OPEN: &str = "open";

/// What a planning card decides on, as the `target` string the chat module
/// passes to `ChatSource::decide`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanningTarget {
    /// A proposed board change, decided on the conversation that owns it.
    Action {
        conversation_id: String,
        action_id: String,
    },
    /// A refinement session: every pending proposal, or one.
    Refinement {
        session_id: String,
        action_id: Option<String>,
    },
    /// Switch the screen to a breakout conversation.
    Breakout { conversation_id: String },
}

impl PlanningTarget {
    pub fn key(&self) -> String {
        match self {
            Self::Action {
                conversation_id,
                action_id,
            } => format!("action:{conversation_id}:{action_id}"),
            Self::Refinement {
                session_id,
                action_id: None,
            } => format!("refinement:{session_id}"),
            Self::Refinement {
                session_id,
                action_id: Some(action),
            } => format!("refinement:{session_id}:{action}"),
            Self::Breakout { conversation_id } => format!("breakout:{conversation_id}"),
        }
    }

    pub fn parse(target: &str) -> Option<Self> {
        let (kind, rest) = target.split_once(':')?;
        let mut parts = rest.splitn(2, ':');
        let first = parts.next().filter(|part| !part.is_empty())?.to_owned();
        let second = parts
            .next()
            .filter(|part| !part.is_empty())
            .map(str::to_owned);
        Some(match kind {
            "action" => Self::Action {
                conversation_id: first,
                action_id: second?,
            },
            "refinement" => Self::Refinement {
                session_id: first,
                action_id: second,
            },
            "breakout" if second.is_none() => Self::Breakout {
                conversation_id: first,
            },
            _ => return None,
        })
    }
}

/// The targets in `entries` still waiting for the user: pending proposals,
/// and refinement sessions (and their proposals) with something pending.
pub fn open_decisions(entries: &[ChatEntry]) -> HashSet<String> {
    let mut open = HashSet::new();
    for widget in entries.iter().filter_map(|entry| entry.widget.as_ref()) {
        match &widget.kind {
            WidgetKind::PlanningAction => {
                let action = &widget.data["action"];
                if widget.text("kind") == "proposal" && text(action, "status") == "pending" {
                    open.insert(
                        PlanningTarget::Action {
                            conversation_id: text(action, "conversationId"),
                            action_id: text(action, "id"),
                        }
                        .key(),
                    );
                }
            }
            WidgetKind::PlanningRefinement => {
                let session = &widget.data["session"];
                let session_id = text(session, "id");
                let pending = pending_proposals(session);
                if !pending.is_empty() {
                    open.insert(
                        PlanningTarget::Refinement {
                            session_id: session_id.clone(),
                            action_id: None,
                        }
                        .key(),
                    );
                }
                for action_id in pending {
                    open.insert(
                        PlanningTarget::Refinement {
                            session_id: session_id.clone(),
                            action_id: Some(action_id),
                        }
                        .key(),
                    );
                }
            }
            _ => {}
        }
    }
    open
}

/// The pending proposal ids of a refinement session, in note order.
pub fn pending_proposals(session: &Value) -> Vec<String> {
    array(session, "notes")
        .iter()
        .flat_map(|note| array(note, "proposals"))
        .filter(|proposal| text(proposal, "status") == "pending")
        .map(|proposal| text(proposal, "actionId"))
        .filter(|id| !id.is_empty())
        .collect()
}

/// A proposal card's title, as the web's `ActionList` picks it.
pub fn action_title(action: &Value) -> String {
    let input = &action["action"];
    match (text(input, "title"), text(input, "taskId")) {
        (title, _) if !title.is_empty() => title,
        (_, task) if !task.is_empty() => task,
        _ => "Project change".to_owned(),
    }
}

/// The kind tag (`create task`, `delegate`…).
pub fn action_kind(action: &Value) -> String {
    text(&action["action"], "kind").replace('_', " ")
}

/// The apply button's wording.
pub fn apply_label(action: &Value) -> &'static str {
    let input = &action["action"];
    match text(input, "kind").as_str() {
        "delegate" => "Approve worker start",
        "refine_note" if text(input, "intent") == "update" => "Update ticket",
        "refine_note" => "Create ticket",
        _ => "Apply change",
    }
}

/// A transcript line for a recorded action outcome, a port of the web's
/// `planningHistoryEntry` for the event types the projection keeps.
pub fn outcome_title(event_type: &str, payload: &Value) -> String {
    let operation = match payload.get("action") {
        Some(input) if input.is_object() => {
            let target = match (text(input, "title"), text(input, "taskId")) {
                (title, _) if !title.is_empty() => title,
                (_, task) if !task.is_empty() => task,
                _ => "task".to_owned(),
            };
            match text(input, "kind").as_str() {
                "create_task" => format!("Create task: {target}"),
                "update_task" if text(input, "status") == "cancelled" => {
                    format!("Cancel task: {target}")
                }
                "update_task" => format!("Update task: {target}"),
                "delegate" => format!("Start worker for {target}"),
                "refine_note" if text(input, "intent") == "update" => {
                    format!("Update ticket from note: {target}")
                }
                "refine_note" => format!("Create ticket from note: {target}"),
                _ => "Project change".to_owned(),
            }
        }
        _ => "Project change".to_owned(),
    };
    match event_type {
        "action.result" if payload.get("ok") == Some(&Value::Bool(true)) => {
            format!("Applied · {operation}")
        }
        "action.result" => format!("Could not apply · {operation}"),
        "action.dismissed" => format!("Dismissed · {operation}"),
        "action.superseded" => format!("Superseded · {operation}"),
        _ => operation,
    }
}

fn text(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn conversation_path(id: &str) -> String {
    format!("/api/planning/conversations/{}", encode(id))
}

/// `POST /api/planning/conversations/:id/messages`. The request id makes a
/// retried send idempotent; `adapter`/`model` override this turn only.
pub fn message_body(text: &str, request_id: &str, adapter: Option<&str>) -> Value {
    let mut body = json!({ "text": text.trim(), "requestId": request_id });
    if let Some(adapter) = adapter.map(str::trim).filter(|a| !a.is_empty()) {
        body["adapter"] = json!(adapter);
        body["model"] = json!(crate::design::HARNESS_DEFAULT_MODEL);
    }
    body
}

impl ApiClient {
    pub fn planning(&self, project_id: &str) -> ApiResult<PlanningOverview> {
        self.get_json(&format!("/api/projects/{}/planning", encode(project_id)))
    }

    /// Start a PM conversation, as the web's first send or "+ New
    /// conversation" does.
    pub fn planning_create(
        &self,
        project_id: &str,
        title: &str,
    ) -> ApiResult<PlanningConversation> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            conversation: PlanningConversation,
        }
        let value = self.send_json(
            "POST",
            &format!("/api/projects/{}/planning", encode(project_id)),
            json!({ "title": title }),
        )?;
        serde_json::from_value::<Body>(value)
            .map(|body| body.conversation)
            .map_err(|error| crate::api::ApiError::Decode(error.to_string()))
    }

    pub fn planning_message(&self, conversation_id: &str, body: Value) -> ApiResult<Value> {
        self.send_json(
            "POST",
            &format!("{}/messages", conversation_path(conversation_id)),
            body,
        )
    }

    pub fn planning_stop(&self, conversation_id: &str) -> ApiResult<Value> {
        self.send_json(
            "POST",
            &format!("{}/stop", conversation_path(conversation_id)),
            json!({}),
        )
    }

    pub fn planning_action(
        &self,
        conversation_id: &str,
        action_id: &str,
        decision: &str,
    ) -> ApiResult<Value> {
        self.send_json(
            "POST",
            &format!(
                "{}/actions/{}",
                conversation_path(conversation_id),
                encode(action_id)
            ),
            json!({ "decision": decision }),
        )
    }

    pub fn planning_refinement(
        &self,
        conversation_id: &str,
        session_id: &str,
        decision: &str,
        action_id: Option<&str>,
    ) -> ApiResult<Value> {
        let mut body = json!({ "decision": decision });
        if let Some(action) = action_id {
            body["actionIds"] = json!([action]);
        }
        self.send_json(
            "POST",
            &format!(
                "{}/refinements/{}/decisions",
                conversation_path(conversation_id),
                encode(session_id)
            ),
            body,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatEntryKind, ChatWidgetData};

    fn widget(kind: WidgetKind, data: Value) -> ChatEntry {
        ChatEntry {
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData { kind, data }),
            ..Default::default()
        }
    }

    #[test]
    fn conversations_pick_their_surface_label_and_composer() {
        let pm: PlanningConversation =
            serde_json::from_value(json!({ "id": "c1", "title": "Release", "updatedAt": "x" }))
                .unwrap();
        assert_eq!(pm.surface(), ChatSurface::Planning);
        assert_eq!(pm.label(), "Release");
        assert!(pm.composer().stop && pm.composer().harness_picker);
        assert!(!pm.composer().queue_while_running && !pm.composer().interrupt);
        let breakout = PlanningConversation {
            kind: "breakout".into(),
            ..pm.clone()
        };
        assert_eq!(breakout.surface(), ChatSurface::Breakout);
        assert_eq!(breakout.label(), "Breakout · Release");
        assert_eq!(
            breakout.composer().placeholder.idle,
            "Message the breakout agent…"
        );
        let mcp = PlanningConversation {
            kind: "mcp".into(),
            ..pm
        };
        assert!(mcp.is_external() && !mcp.composer().harness_picker);
    }

    #[test]
    fn targets_round_trip() {
        for target in [
            PlanningTarget::Action {
                conversation_id: "c1".into(),
                action_id: "a1".into(),
            },
            PlanningTarget::Refinement {
                session_id: "s1".into(),
                action_id: None,
            },
            PlanningTarget::Refinement {
                session_id: "s1".into(),
                action_id: Some("a2".into()),
            },
            PlanningTarget::Breakout {
                conversation_id: "c2".into(),
            },
        ] {
            assert_eq!(PlanningTarget::parse(&target.key()), Some(target));
        }
        assert_eq!(PlanningTarget::parse("action:c1"), None);
        assert_eq!(PlanningTarget::parse("approval:x"), None);
        assert_eq!(PlanningTarget::parse("nonsense"), None);
    }

    #[test]
    fn open_decisions_are_pending_proposals_and_refinements() {
        let entries = vec![
            widget(
                WidgetKind::PlanningAction,
                json!({ "kind": "proposal", "action": { "id": "a1", "conversationId": "c1", "status": "pending" } }),
            ),
            widget(
                WidgetKind::PlanningAction,
                json!({ "kind": "proposal", "action": { "id": "a2", "conversationId": "c1", "status": "applying" } }),
            ),
            widget(
                WidgetKind::PlanningAction,
                json!({ "kind": "outcome", "actionId": "a3", "payload": {} }),
            ),
            widget(
                WidgetKind::PlanningRefinement,
                json!({ "session": { "id": "s1", "notes": [
                    { "proposals": [ { "actionId": "r1", "status": "pending" }, { "actionId": "r2", "status": "applied" } ] },
                    { "proposals": [ { "actionId": "r3", "status": "pending" } ] }
                ] } }),
            ),
            widget(
                WidgetKind::PlanningRefinement,
                json!({ "session": { "id": "s2", "notes": [ { "proposals": [ { "actionId": "r4", "status": "applied" } ] } ] } }),
            ),
        ];
        let mut open: Vec<_> = open_decisions(&entries).into_iter().collect();
        open.sort();
        assert_eq!(
            open,
            [
                "action:c1:a1",
                "refinement:s1",
                "refinement:s1:r1",
                "refinement:s1:r3"
            ]
        );
    }

    #[test]
    fn card_wording_follows_the_web() {
        let delegate = json!({ "action": { "kind": "delegate", "taskId": "t1" } });
        assert_eq!(action_title(&delegate), "t1");
        assert_eq!(apply_label(&delegate), "Approve worker start");
        let create = json!({ "action": { "kind": "create_task", "title": "Ship it" } });
        assert_eq!(action_title(&create), "Ship it");
        assert_eq!(action_kind(&create), "create task");
        assert_eq!(apply_label(&create), "Apply change");
        let refine =
            json!({ "action": { "kind": "refine_note", "intent": "update", "title": "N" } });
        assert_eq!(apply_label(&refine), "Update ticket");
        assert_eq!(action_title(&json!({ "action": {} })), "Project change");

        let payload =
            json!({ "ok": true, "action": { "kind": "create_task", "title": "Ship it" } });
        assert_eq!(
            outcome_title("action.result", &payload),
            "Applied · Create task: Ship it"
        );
        assert_eq!(
            outcome_title("action.result", &json!({ "ok": false })),
            "Could not apply · Project change"
        );
        assert_eq!(
            outcome_title(
                "action.dismissed",
                &json!({ "action": { "kind": "update_task", "status": "cancelled", "taskId": "t" } })
            ),
            "Dismissed · Cancel task: t"
        );
    }

    #[test]
    fn a_message_body_carries_the_request_id_and_an_optional_harness() {
        assert_eq!(
            message_body(" hi ", "r1", None),
            json!({ "text": "hi", "requestId": "r1" })
        );
        assert_eq!(
            message_body("hi", "r1", Some("codex")),
            json!({ "text": "hi", "requestId": "r1", "adapter": "codex", "model": "default" })
        );
        assert_eq!(
            message_body("hi", "r1", Some(" ")),
            json!({ "text": "hi", "requestId": "r1" })
        );
    }
}
