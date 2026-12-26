use crate::api::{ApiClient, ApiResult};
use crate::chat::{ChatRef, ChatSurface};
use crate::de;
pub use autopilot_contracts::pending::PendingKind;
use serde::Deserialize;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RequestLinks {
    #[serde(deserialize_with = "de::opt_string")]
    pub workstream_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub ticket_id: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub chat: Option<ChatRef>,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    Workstream(String),
    Conversation(String),
    Design(String),
    Ticket(String),
    ProjectManager,
}

impl Request {
    pub fn destination(&self) -> Destination {
        let links = &self.links;
        let chat = links.chat.as_ref().filter(|chat| !chat.id.is_empty());
        match (chat.map(|chat| chat.surface), chat) {
            (Some(ChatSurface::Workstream), Some(chat)) => return Destination::Workstream(chat.id.clone()),
            (Some(ChatSurface::Planning | ChatSurface::Breakout), Some(chat)) => return Destination::Conversation(chat.id.clone()),
            _ => {}
        }
        if let Some(id) = &links.workstream_id {
            return Destination::Workstream(id.clone());
        }
        match &links.ticket_id {
            Some(id) if self.kind == Some(PendingKind::Design) => Destination::Design(id.clone()),
            Some(id) => Destination::Ticket(id.clone()),
            None => Destination::ProjectManager,
        }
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

impl ApiClient {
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
