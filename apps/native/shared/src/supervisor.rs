//! Portfolio data and routing state. GPUI only renders this model; dispatch
//! uses an explicit destination, never the project whose source is inspected.
use crate::api::{ApiClient, ApiResult};
use crate::chat::{ComposerPlaceholder, ComposerSpec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const ID: &str = "head-of-product";
pub const TABS: [&str; 4] = ["Conversation", "Project overview", "Initiatives", "Delegations"];

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Overview {
    pub read_at: String,
    pub limits: String,
    pub projects: Vec<Project>,
    pub attention_count: usize,
    pub delegations: Vec<Delegation>,
}
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub stage: String,
    pub conversation_id: Option<String>,
    pub conditions: Vec<String>,
    pub reports: Vec<Report>,
    pub active_work: usize,
    pub source_at: Option<String>,
    pub coverage: String,
    pub initiatives: Vec<Initiative>,
    pub initiatives_signed_off: usize,
}
/// A project's major initiative as the Head of Product tracks it: the outcome
/// and its standing, without the PM's items, phases or evidence.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Initiative {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub owner: String,
    pub status: String,
    pub status_label: String,
    pub tone: String,
    pub headline: String,
    pub updated_at: String,
}
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Report {
    pub seq: i64,
    pub conversation_id: String,
    pub report: Value,
    pub unresolved: bool,
}
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Delegation {
    pub seq: i64,
    pub project_id: String,
    pub project_name: String,
    pub conversation_id: String,
    pub turn_id: String,
    pub text: String,
    pub source_seq: Option<i64>,
    pub created_at: String,
    pub state: String,
    pub response: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Destination {
    pub project_id: String,
    pub project_name: String,
    pub source_seq: Option<i64>,
}

/// A failed network write may already have reached its PM. Freeze the exact
/// text, request key and destination until it has been reconciled by retry.
#[derive(Debug, Default)]
pub struct Routing {
    pub destination: Option<Destination>,
    pending: Option<(String, String, Option<Destination>)>,
}
impl Routing {
    pub fn bind(&mut self, destination: Option<Destination>) -> Result<(), String> {
        if self.pending.is_some() {
            return Err("Delivery is not confirmed. Retry the original message before changing its destination.".into());
        }
        self.destination = destination;
        Ok(())
    }
    pub fn request(&mut self, text: &str, key: &str) -> Result<Value, String> {
        if let Some((_, prior, _)) = &self.pending {
            if prior != text {
                return Err("Delivery is not confirmed. Restore and retry the original message; a second operation has not been sent.".into());
            }
        } else {
            self.pending = Some((key.to_owned(), text.to_owned(), self.destination.clone()));
        }
        let (key, text, destination) = self.pending.as_ref().expect("reserved request");
        let mut body = json!({ "text": text, "requestKey": key });
        if let Some(target) = destination {
            body["projectId"] = json!(target.project_id);
            if let Some(seq) = target.source_seq {
                body["sourceSeq"] = json!(seq);
            }
        }
        Ok(body)
    }
    pub fn can_discuss(&self, project: &str) -> bool {
        self.pending.is_none()
            && self
                .destination
                .as_ref()
                .is_none_or(|d| d.project_id == project)
    }
    pub fn settled(&mut self) {
        self.pending = None;
    }
    pub fn uncertain(&self) -> bool {
        self.pending.is_some()
    }
    pub fn label(&self) -> String {
        match &self.destination {
            Some(d) => format!(
                "To: {} · PM{}",
                d.project_name,
                if d.source_seq.is_some() {
                    " · escalation reply"
                } else {
                    ""
                }
            ),
            None => "Portfolio report · no instruction will be broadcast".into(),
        }
    }
    pub fn access_changed(&mut self, projects: &[Project]) {
        if self
            .destination
            .as_ref()
            .is_some_and(|d| !projects.iter().any(|p| p.id == d.project_id))
        {
            // Keep an uncertain dispatch frozen; server rechecks authorization.
            if self.pending.is_none() {
                self.destination = None;
            }
        }
    }
}

pub fn condition_label(condition: &str) -> &str {
    match condition {
        "healthy" => "Healthy",
        "at_risk" => "At risk",
        "blocked" => "Blocked",
        "needs_decision" => "Needs decision",
        _ => "Unknown",
    }
}
pub fn condition_status(condition: &str) -> &'static str {
    match condition {
        "healthy" => "done",
        "blocked" => "failed",
        "at_risk" => "needs_action",
        "needs_decision" => "needs_action",
        _ => "unknown",
    }
}
/// The projects that track initiatives, in portfolio order, and how many
/// initiatives are open across them.
pub fn with_initiatives(projects: &[Project]) -> (Vec<&Project>, usize) {
    let tracked: Vec<&Project> = projects.iter().filter(|p| !p.initiatives.is_empty()).collect();
    let open = tracked.iter().map(|p| p.initiatives.len()).sum();
    (tracked, open)
}
/// The line under a project's name on the Initiatives tab.
pub fn initiatives_summary(project: &Project) -> String {
    let open = project.initiatives.len();
    let mut text = format!("{open} open initiative{}", if open == 1 { "" } else { "s" });
    if project.initiatives_signed_off > 0 {
        text.push_str(&format!(" · {} signed off", project.initiatives_signed_off));
    }
    text
}
pub fn delivery_label(state: &str) -> &str {
    match state {
        "acknowledged" => "PM acknowledged · in progress",
        "responded" => "PM responded · verify outcome in source reports",
        "failed" => "PM turn failed",
        "cancelled" => "PM turn cancelled",
        _ => "Queued · awaiting PM acknowledgement",
    }
}
pub fn composer() -> ComposerSpec {
    ComposerSpec {
        stop: true,
        // `CHAT_SPECS.supervisor.composer`: any harness and model the app allows.
        harness_picker: true,
        placeholder: ComposerPlaceholder {
            idle: "Ask about any project, or tell me what a PM should do".into(),
            running: "Working…".into(),
            locked: "Portfolio unavailable".into(),
        },
        ..Default::default()
    }
}
impl ApiClient {
    pub fn supervisor(&self) -> ApiResult<Overview> {
        self.get_json("/api/supervisor")
    }
}

/// Local navigation target; this does not authorize a reply on the server.
pub fn reply_target(project: &str, seq: i64) -> String {
    format!("supervisor-reply:{project}:{seq}")
}
pub fn parse_reply_target(target: &str) -> Option<(String, i64)> {
    let (project, seq) = target.strip_prefix("supervisor-reply:")?.rsplit_once(':')?;
    let seq = seq.parse::<i64>().ok()?;
    (!project.is_empty() && seq > 0).then(|| (project.to_owned(), seq))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn destination(id: &str) -> Destination {
        Destination {
            project_id: id.into(),
            project_name: id.into(),
            source_seq: Some(42),
        }
    }
    #[test]
    fn uncertain_delivery_freezes_text_key_and_project_until_acknowledged() {
        let mut r = Routing::default();
        r.bind(Some(destination("one"))).unwrap();
        let first = r.request("Please investigate", "key-one").unwrap();
        assert!(r.bind(Some(destination("two"))).is_err());
        assert!(r.request("Different operation", "key-two").is_err());
        assert_eq!(r.request("Please investigate", "key-two").unwrap(), first);
        assert_eq!(first["projectId"], "one");
        assert_eq!(first["sourceSeq"], 42);
        assert!(!r.can_discuss("two"));
        r.settled();
        assert!(!r.can_discuss("two"));
        assert!(r.can_discuss("one"));
        r.bind(Some(destination("two"))).unwrap();
        assert_eq!(r.request("Next", "next-key").unwrap()["projectId"], "two");
    }
    #[test]
    fn portfolio_never_silently_broadcasts_and_access_changes_clear_binding() {
        let mut r = Routing::default();
        assert!(r
            .request("Status?", "one")
            .unwrap()
            .get("projectId")
            .is_none());
        r.settled();
        r.bind(Some(destination("removed"))).unwrap();
        r.access_changed(&[]);
        assert!(r.destination.is_none());
    }
    #[test]
    fn initiatives_are_listed_per_project_with_what_was_signed_off() {
        let overview: Overview = serde_json::from_value(json!({ "projects": [
            { "id": "a", "name": "A", "initiatives": [{ "id": "i1", "title": "Checkout", "statusLabel": "In progress", "tone": "info" }], "initiativesSignedOff": 2 },
            { "id": "b", "name": "B" },
        ] }))
        .unwrap();
        let (tracked, open) = with_initiatives(&overview.projects);
        assert_eq!(tracked.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(open, 1);
        assert_eq!(initiatives_summary(tracked[0]), "1 open initiative · 2 signed off");
    }
    #[test]
    fn head_of_product_composer_offers_the_harness_picker() {
        assert!(composer().harness_picker && composer().stop);
    }
    #[test]
    fn pm_response_never_claims_completion() {
        assert!(delivery_label("responded").contains("verify outcome"));
        assert!(delivery_label("queued").contains("awaiting"));
        assert_eq!(condition_label("unknown"), "Unknown");
        let target = reply_target("one", 42);
        assert_eq!(parse_reply_target(&target), Some(("one".into(), 42)));
        assert!(parse_reply_target("supervisor-reply:one:-1").is_none());
    }
}
