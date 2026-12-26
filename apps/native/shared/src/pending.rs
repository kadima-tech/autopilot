use crate::api::{encode, ApiClient, ApiResult};
use crate::chat::choice::ChoiceOption;
use crate::chat::{ChatRef, ChatSurface};
use crate::de;
use crate::needs_action::Action;
use autopilot_contracts::delegations::DelegationReview;
pub use autopilot_contracts::pending::{HandledBy, PendingKind};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RequestLinks {
    #[serde(deserialize_with = "de::opt_string")]
    pub workstream_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub ticket_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub ticket_identifier: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub chat: Option<ChatRef>,
    #[serde(deserialize_with = "de::opt_string")]
    pub run_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub approval_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub action_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub design_review_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub change_url: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub change_number: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApprovalAsked {
    #[serde(deserialize_with = "de::string")]
    pub action: String,
    pub scope: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Request {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    /// `None` for a kind that a newer server added.
    #[serde(deserialize_with = "de::opt")]
    pub kind: Option<PendingKind>,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_name: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub subject: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::string")]
    pub since: String,
    pub links: RequestLinks,
    #[serde(deserialize_with = "de::vec")]
    pub actions: Vec<Action>,
    #[serde(deserialize_with = "de::vec")]
    pub options: Vec<ChoiceOption>,
    #[serde(deserialize_with = "de::opt")]
    pub approval: Option<ApprovalAsked>,
    pub proposal: Value,
    pub setting: Value,
    #[serde(deserialize_with = "de::opt")]
    pub review: Option<DelegationReview>,
    #[serde(deserialize_with = "de::opt_string")]
    pub head: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub merge_blocked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    Workstream(String),
    Conversation(String),
    Design(String),
    Ticket(String),
    ProjectManager,
}

impl RequestLinks {
    pub fn destination(&self, kind: Option<PendingKind>) -> Destination {
        let chat = self.chat.as_ref().filter(|chat| !chat.id.is_empty());
        match (chat.map(|chat| chat.surface), chat) {
            (Some(ChatSurface::Workstream), Some(chat)) => return Destination::Workstream(chat.id.clone()),
            (Some(ChatSurface::Planning | ChatSurface::Breakout), Some(chat)) => return Destination::Conversation(chat.id.clone()),
            _ => {}
        }
        if let Some(id) = &self.workstream_id {
            return Destination::Workstream(id.clone());
        }
        match &self.ticket_id {
            Some(id) if kind == Some(PendingKind::Design) => Destination::Design(id.clone()),
            Some(id) => Destination::Ticket(id.clone()),
            None => Destination::ProjectManager,
        }
    }
}

impl Request {
    pub fn destination(&self) -> Destination {
        self.links.destination(self.kind)
    }

    pub fn place(&self) -> RequestPlace {
        RequestPlace { since: self.since.clone(), id: self.id.clone() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RequestPlace {
    pub since: String,
    pub id: String,
}

pub fn next<'a>(feed: &'a [Request], after: Option<&RequestPlace>) -> Option<&'a Request> {
    after.and_then(|after| feed.iter().find(|request| &request.place() > after)).or_else(|| feed.first())
}

pub const NOTHING: &str = "Nothing pending";

pub fn heading(count: Option<usize>) -> String {
    match count {
        None => "Pending not read yet".to_owned(),
        Some(0) => NOTHING.to_owned(),
        Some(count) => format!("{count} pending"),
    }
}

pub fn icon(kind: Option<PendingKind>) -> &'static str {
    match kind {
        Some(PendingKind::Approval) => "shield",
        Some(PendingKind::Review | PendingKind::ReadyToMerge) => "branch",
        Some(PendingKind::Failure) => "warning",
        Some(PendingKind::Setting) => "key",
        Some(PendingKind::Design) => "swatch",
        Some(PendingKind::Proposal | PendingKind::Refinement) => "document",
        Some(PendingKind::Question) | None => "question",
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Handled {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::opt")]
    pub kind: Option<PendingKind>,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_name: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub subject: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub outcome: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub note: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub handled_by: Option<HandledBy>,
    #[serde(deserialize_with = "de::string")]
    pub handled_at: String,
    pub links: RequestLinks,
}

impl Handled {
    pub fn destination(&self) -> Destination {
        self.links.destination(self.kind)
    }

    pub fn line(&self) -> String {
        let by = (self.handled_by == Some(HandledBy::Voice)).then_some("by voice");
        [Some(self.project_name.as_str()), Some(self.outcome.as_str()), by].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{b7} ")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HandledPage {
    #[serde(deserialize_with = "de::vec")]
    pub items: Vec<Handled>,
    #[serde(deserialize_with = "de::opt_string")]
    pub next_cursor: Option<String>,
}

impl ApiClient {
    pub fn handled(&self, before: Option<&str>) -> ApiResult<HandledPage> {
        let page = before.map(|cursor| format!("?before={}", encode(cursor))).unwrap_or_default();
        self.get_json(&format!("/api/pending/handled{page}"))
    }

    pub fn pending(&self) -> ApiResult<Vec<Request>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            items: Vec<Request>,
        }
        Ok(self.get_json::<Body>("/api/pending")?.items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(id: &str, since: &str) -> Request {
        Request { id: id.into(), since: since.into(), ..Default::default() }
    }

    fn feed() -> Vec<Request> {
        vec![request("b", "2026-01-01T10:00:00Z"), request("a", "2026-01-01T11:00:00Z"), request("c", "2026-01-01T11:00:00Z")]
    }

    fn id(request: Option<&Request>) -> Option<&str> {
        request.map(|request| request.id.as_str())
    }

    #[test]
    fn next_walks_from_the_oldest_request_and_starts_over() {
        let feed = feed();
        assert_eq!(id(next(&feed, None)), Some("b"));
        assert_eq!(id(next(&feed, Some(&feed[0].place()))), Some("a"));
        assert_eq!(id(next(&feed, Some(&feed[1].place()))), Some("c"), "equally old: by id");
        assert_eq!(id(next(&feed, Some(&feed[2].place()))), Some("b"));
        assert_eq!(id(next(&[], None)), None);
    }

    #[test]
    fn the_heading_does_not_claim_an_empty_list_before_it_is_read() {
        assert_eq!([None, Some(0), Some(5)].map(heading), ["Pending not read yet", "Nothing pending", "5 pending"]);
    }

    #[test]
    fn next_goes_on_from_a_request_that_was_handled() {
        let mut feed = feed();
        let handled = feed.remove(1).place();
        assert_eq!(id(next(&feed, Some(&handled))), Some("c"));
    }

    #[test]
    fn a_request_of_a_newer_kind_is_still_listed() {
        let request: Request = serde_json::from_value(json!({
            "id": "document:1", "kind": "document_review", "projectId": "p", "title": "Read the brief",
            "since": "2026-01-01T10:00:00Z", "links": { "chat": { "surface": "somewhere", "id": "x" }, "workstreamId": null }
        }))
        .unwrap();
        assert_eq!(request.kind, None);
        assert_eq!(request.title, "Read the brief");
        assert_eq!(request.destination(), Destination::ProjectManager);
    }

    #[test]
    fn a_handled_request_says_where_and_what_came_of_it() {
        let page: HandledPage = serde_json::from_value(json!({ "items": [
            { "id": "a", "kind": "question", "projectName": "Notes", "outcome": "Answered: Emulator", "handledBy": "voice", "links": { "workstreamId": "ws" } },
            { "id": "b", "kind": "review", "projectName": "Notes", "outcome": "Merged", "handledBy": "user" },
        ], "nextCursor": "9~approval:a" }))
        .unwrap();
        assert_eq!(page.items.iter().map(Handled::line).collect::<Vec<_>>(), ["Notes \u{b7} Answered: Emulator \u{b7} by voice", "Notes \u{b7} Merged"]);
        assert_eq!(page.items[0].destination(), Destination::Workstream("ws".into()));
        assert_eq!(page.next_cursor.as_deref(), Some("9~approval:a"));
    }

    #[test]
    fn a_request_opens_where_it_can_be_answered() {
        let at = |kind: PendingKind, links: serde_json::Value| Request { kind: Some(kind), links: serde_json::from_value(links).unwrap(), ..Default::default() }.destination();
        let chat = |surface: &str, id: &str| json!({ "surface": surface, "id": id });
        assert_eq!(at(PendingKind::Approval, json!({ "workstreamId": "ws", "chat": chat("workstream", "ws") })), Destination::Workstream("ws".into()));
        assert_eq!(at(PendingKind::Proposal, json!({ "ticketId": "t", "chat": chat("planning", "pm") })), Destination::Conversation("pm".into()));
        assert_eq!(at(PendingKind::Refinement, json!({ "chat": chat("breakout", "b") })), Destination::Conversation("b".into()));
        assert_eq!(at(PendingKind::Design, json!({ "ticketId": "t", "chat": chat("design", "review") })), Destination::Design("t".into()));
        assert_eq!(at(PendingKind::Setting, json!({ "ticketId": "t" })), Destination::Ticket("t".into()));
        assert_eq!(at(PendingKind::Setting, json!({})), Destination::ProjectManager);
    }
}
