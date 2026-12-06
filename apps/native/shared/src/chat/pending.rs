//! Queue and steer: messages a chat accepted while a turn was running, a
//! port of `ChatPendingMessage`/`ChatDelivery` in
//! `packages/contracts/src/chat.ts`. The server keeps and delivers them
//! (`apps/plugin-host/src/domain/chat/pending.ts`); this module holds the wording
//! and the command payloads every chat surface shares.

use super::ChatRef;
use crate::de;
use crate::present::clock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// `ChatDeliveryMode`: wait for the running turn, or stop it and go next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryMode {
    Steer,
    /// The default, and what an unknown mode from a newer server reads as.
    #[default]
    #[serde(other)]
    Queue,
}

impl DeliveryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryMode::Queue => "queue",
            DeliveryMode::Steer => "steer",
        }
    }

    /// The badge a pending message carries, so queue and steer never mix.
    pub fn label(self) -> &'static str {
        match self {
            DeliveryMode::Queue => "Queued",
            DeliveryMode::Steer => "Steer",
        }
    }

    /// What switching to the other mode does, as its button says it.
    pub fn switch_label(self) -> &'static str {
        match self {
            DeliveryMode::Queue => "Send now",
            DeliveryMode::Steer => "Queue instead",
        }
    }

    pub fn other(self) -> Self {
        match self {
            DeliveryMode::Queue => DeliveryMode::Steer,
            DeliveryMode::Steer => DeliveryMode::Queue,
        }
    }
}

/// `ChatDelivery`, on a delivered user message that waited.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Delivery {
    pub mode: DeliveryMode,
    #[serde(deserialize_with = "de::string")]
    pub sent_at: String,
}

impl Delivery {
    /// The line under a delivered message: how it waited and when it was
    /// sent; the entry's own time is when it was delivered.
    pub fn line(&self, delivered_at: &str) -> String {
        let (sent, delivered) = (clock(&self.sent_at), clock(delivered_at));
        let how = match self.mode {
            DeliveryMode::Queue => "Queued",
            DeliveryMode::Steer => "Steered — interrupted the previous turn",
        };
        match (sent.is_empty(), delivered.is_empty()) {
            (false, false) => format!("{how} · sent {sent}, delivered {delivered}"),
            (false, true) => format!("{how} · sent {sent}"),
            _ => how.to_owned(),
        }
    }
}

/// `ChatPendingMessage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PendingMessage {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub text: String,
    /// `AttachmentRef`s recorded with a message that carried images.
    pub attachments: Vec<Value>,
    pub mode: DeliveryMode,
    /// `pending`, `delivering` or `failed`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub sent_at: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
}

impl PendingMessage {
    pub fn failed(&self) -> bool {
        self.status == "failed"
    }

    /// The `theme::pill` status its badge is drawn in: a steer stands out
    /// from a queued message, and a failed one reads as failed.
    pub fn pill_status(&self) -> &'static str {
        match (self.failed(), self.mode) {
            (true, _) => "failed",
            (false, DeliveryMode::Steer) => "in_progress",
            (false, DeliveryMode::Queue) => "backlog",
        }
    }

    /// Edit, remove and switching mode are refused once delivery started.
    pub fn editable(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "failed")
    }

    /// The images waiting with this message, so a queued send never looks
    /// like text only.
    pub fn attachment_line(&self) -> Option<String> {
        if self.attachments.is_empty() {
            return None;
        }
        let names: Vec<&str> = self
            .attachments
            .iter()
            .filter_map(|attachment| attachment.get("name").and_then(Value::as_str))
            .filter(|name| !name.is_empty())
            .take(3)
            .collect();
        let count = self.attachments.len();
        let noun = if count == 1 { "image" } else { "images" };
        let detail = if names.is_empty() {
            String::new()
        } else {
            format!(" · {}", names.join(", "))
        };
        Some(format!("{count} {noun} attached{detail}"))
    }

    /// The status beside the badge.
    pub fn status_line(&self) -> String {
        let sent = clock(&self.sent_at);
        let sent = if sent.is_empty() {
            String::new()
        } else {
            format!(" · sent {sent}")
        };
        match self.status.as_str() {
            "delivering" => format!("Delivering…{sent}"),
            "failed" => format!(
                "Not delivered: {}{sent}",
                self.error.as_deref().unwrap_or("the chat refused it")
            ),
            _ => match self.mode {
                DeliveryMode::Queue => {
                    format!("Sent, delivered as the next turn{sent}")
                }
                DeliveryMode::Steer => format!("Sent, stopping the current turn{sent}"),
            },
        }
    }
}

/// Why pending messages are not moving while nothing runs, or `None` when
/// they are on their way. A failed or stopped turn holds the queue for the
/// user; a failed delivery holds the messages behind it.
pub fn held_line(
    pending: &[PendingMessage],
    running: bool,
    last_status: Option<&str>,
) -> Option<String> {
    if running || pending.is_empty() {
        return None;
    }
    if pending.first().is_some_and(PendingMessage::failed) {
        return Some(
            "Held behind a message that could not be delivered. Retry, edit or remove it."
                .to_owned(),
        );
    }
    match last_status {
        Some("failed") => {
            Some("Held because the last turn failed. Deliver them when you are ready.".to_owned())
        }
        Some("cancelled") => Some(
            "Held because the last turn was stopped. Deliver them when you are ready.".to_owned(),
        ),
        _ => Some("Waiting to be delivered.".to_owned()),
    }
}

/// What the user can do to a pending message before it is delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingAction {
    Edit {
        id: String,
        text: String,
    },
    SetMode {
        id: String,
        mode: DeliveryMode,
    },
    Remove {
        id: String,
    },
    /// Deliver held messages now; with `id`, that failed message is retried first.
    Deliver {
        id: Option<String>,
    },
}

impl PendingAction {
    /// The message this acts on, if one.
    pub fn id(&self) -> Option<&str> {
        match self {
            PendingAction::Edit { id, .. }
            | PendingAction::SetMode { id, .. }
            | PendingAction::Remove { id } => Some(id),
            PendingAction::Deliver { id } => id.as_deref(),
        }
    }

    /// The write key the chat tracks this action's request under.
    pub fn key(&self) -> String {
        let verb = match self {
            PendingAction::Edit { .. } => "edit",
            PendingAction::SetMode { .. } => "mode",
            PendingAction::Remove { .. } => "remove",
            PendingAction::Deliver { .. } => "deliver",
        };
        format!("pending-{verb}:{}", self.id().unwrap_or(""))
    }

    /// The `/api/commands` type and payload.
    pub fn command(&self, chat: &ChatRef) -> (&'static str, Value) {
        match self {
            PendingAction::Edit { id, text } => (
                "chat.pending.update",
                json!({ "ref": chat, "id": id, "text": text.trim() }),
            ),
            PendingAction::SetMode { id, mode } => (
                "chat.pending.update",
                json!({ "ref": chat, "id": id, "mode": mode.as_str() }),
            ),
            PendingAction::Remove { id } => {
                ("chat.pending.remove", json!({ "ref": chat, "id": id }))
            }
            PendingAction::Deliver { id: Some(id) } => {
                ("chat.pending.deliver", json!({ "ref": chat, "id": id }))
            }
            PendingAction::Deliver { id: None } => ("chat.pending.deliver", json!({ "ref": chat })),
        }
    }

    /// The refusal shown when the command fails without the server's words.
    pub fn fallback(&self) -> &'static str {
        match self {
            PendingAction::Edit { .. } | PendingAction::SetMode { .. } => {
                "Could not change the pending message."
            }
            PendingAction::Remove { .. } => "Could not remove the pending message.",
            PendingAction::Deliver { .. } => "Could not deliver the pending messages.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatSurface;

    fn message(mode: DeliveryMode, status: &str) -> PendingMessage {
        PendingMessage {
            id: "pmsg_1".into(),
            text: "Also the docs".into(),
            mode,
            status: status.into(),
            error: (status == "failed").then(|| "No runtime.".to_owned()),
            ..Default::default()
        }
    }

    #[test]
    fn a_pending_message_parses_from_the_view_and_unknown_modes_queue() {
        let parsed: PendingMessage = serde_json::from_value(json!({
            "id": "pmsg_1", "text": "Hi", "mode": "steer", "status": "pending",
            "error": null, "sentAt": "2026-11-14T10:02:00.000Z", "updatedAt": "2026-11-14T10:02:00.000Z"
        }))
        .unwrap();
        assert_eq!(parsed.mode, DeliveryMode::Steer);
        assert!(parsed.editable());
        assert_eq!(parsed.attachment_line(), None);
        let odd: PendingMessage = serde_json::from_value(json!({ "mode": "later" })).unwrap();
        assert_eq!(odd.mode, DeliveryMode::Queue);
    }

    #[test]
    fn queue_and_steer_read_differently_everywhere() {
        assert_ne!(DeliveryMode::Queue.label(), DeliveryMode::Steer.label());
        assert_eq!(DeliveryMode::Queue.switch_label(), "Send now");
        assert_eq!(DeliveryMode::Steer.other(), DeliveryMode::Queue);
        assert!(message(DeliveryMode::Queue, "pending")
            .status_line()
            .starts_with("Sent, delivered as the next turn"));
        assert!(message(DeliveryMode::Steer, "pending")
            .status_line()
            .starts_with("Sent, stopping"));
        assert_eq!(
            message(DeliveryMode::Queue, "failed").status_line(),
            "Not delivered: No runtime."
        );
        assert!(!message(DeliveryMode::Queue, "delivering").editable());
        assert!(message(DeliveryMode::Queue, "failed").editable());
        assert_ne!(
            message(DeliveryMode::Queue, "pending").pill_status(),
            message(DeliveryMode::Steer, "pending").pill_status()
        );
        assert_eq!(
            message(DeliveryMode::Steer, "failed").pill_status(),
            "failed"
        );
    }

    #[test]
    fn a_pending_message_shows_the_images_waiting_with_it() {
        let mut image = message(DeliveryMode::Queue, "pending");
        image.attachments = vec![
            json!({ "id": "att_1", "name": "checkout.png" }),
            json!({ "id": "att_2", "name": "cart.png" }),
        ];
        assert_eq!(
            image.attachment_line().as_deref(),
            Some("2 images attached · checkout.png, cart.png")
        );
        image.attachments.truncate(1);
        assert_eq!(
            image.attachment_line().as_deref(),
            Some("1 image attached · checkout.png")
        );
    }

    #[test]
    fn a_delivered_message_says_how_it_waited() {
        let queued = Delivery {
            mode: DeliveryMode::Queue,
            sent_at: String::new(),
        };
        assert_eq!(queued.line(""), "Queued");
        let steered = Delivery {
            mode: DeliveryMode::Steer,
            sent_at: String::new(),
        };
        assert!(steered.line("").starts_with("Steered"));
    }

    #[test]
    fn held_messages_explain_why_they_are_not_moving() {
        let queued = [message(DeliveryMode::Queue, "pending")];
        assert_eq!(held_line(&queued, true, Some("running")), None);
        assert_eq!(held_line(&[], false, Some("failed")), None);
        assert!(held_line(&queued, false, Some("failed"))
            .unwrap()
            .contains("failed"));
        assert!(held_line(&queued, false, Some("cancelled"))
            .unwrap()
            .contains("stopped"));
        let blocked = [
            message(DeliveryMode::Queue, "failed"),
            message(DeliveryMode::Queue, "pending"),
        ];
        assert!(held_line(&blocked, false, Some("completed"))
            .unwrap()
            .contains("could not be delivered"));
    }

    #[test]
    fn actions_name_the_chat_and_the_message() {
        let chat = ChatRef {
            surface: ChatSurface::Planning,
            id: "pconv_1".into(),
        };
        let edit = PendingAction::Edit {
            id: "pmsg_1".into(),
            text: " fixed ".into(),
        };
        assert_eq!(
            edit.command(&chat),
            (
                "chat.pending.update",
                json!({ "ref": { "surface": "planning", "id": "pconv_1" }, "id": "pmsg_1", "text": "fixed" })
            )
        );
        assert_eq!(edit.key(), "pending-edit:pmsg_1");
        let steer = PendingAction::SetMode {
            id: "pmsg_1".into(),
            mode: DeliveryMode::Steer,
        };
        assert_eq!(steer.command(&chat).1["mode"], "steer");
        assert_eq!(
            PendingAction::Remove {
                id: "pmsg_1".into()
            }
            .command(&chat)
            .0,
            "chat.pending.remove"
        );
        assert_eq!(
            PendingAction::Deliver { id: None }.command(&chat).1,
            json!({ "ref": { "surface": "planning", "id": "pconv_1" } })
        );
        assert_eq!(
            PendingAction::Deliver {
                id: Some("pmsg_1".into())
            }
            .command(&chat)
            .1["id"],
            "pmsg_1"
        );
        assert_eq!(
            PendingAction::Deliver { id: None }.key(),
            "pending-deliver:"
        );
    }
}
