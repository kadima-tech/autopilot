//! The PM's initiatives as the Planning "In flight" panel reads them: the
//! `initiatives` of `GET /api/projects/:id/planning` (`InitiativeView` in
//! `apps/plugin-host/src/domain/initiatives.ts`). The server computes every status,
//! label and piece of verified evidence; this module only groups and words
//! them for the panel.

use crate::de;
use crate::present::{clock_at_offset, day_clock_at_offset, local_offset_seconds, parse_iso_seconds};
use serde::Deserialize;
use serde_json::json;

/// One piece of evidence the server verified.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitiativeEvidence {
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub verified_at: String,
    #[serde(deserialize_with = "de::string")]
    pub verified_by: String,
}

/// A ticket, follow-up, check, watch, flag or cleanup item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitiativeItem {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub kind_label: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub owner: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub task_id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::string")]
    pub state_label: String,
    #[serde(deserialize_with = "de::string")]
    pub tone: String,
    #[serde(deserialize_with = "de::vec")]
    pub evidence: Vec<InitiativeEvidence>,
}

impl InitiativeItem {
    /// Finished work: done, or a cancelled ticket. It stops needing attention.
    pub fn is_closed(&self) -> bool {
        self.state == "done" || self.state == "cancelled"
    }

    /// "Check · QA": what the item is and who owns it.
    pub fn caption(&self) -> String {
        if self.owner.is_empty() {
            self.kind_label.clone()
        } else {
            format!("{} · {}", self.kind_label, self.owner)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitiativePhase {
    #[serde(deserialize_with = "de::string")]
    pub phase: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::flag")]
    pub required: bool,
    #[serde(deserialize_with = "de::flag")]
    pub done: bool,
    #[serde(deserialize_with = "de::vec")]
    pub evidence: Vec<InitiativeEvidence>,
    #[serde(deserialize_with = "de::vec")]
    pub open_items: Vec<String>,
}

/// One recorded change: who made it, what it did and what it linked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitiativeEvent {
    #[serde(deserialize_with = "de::string")]
    pub actor_kind: String,
    #[serde(deserialize_with = "de::string")]
    pub actor_name: String,
    #[serde(deserialize_with = "de::string")]
    pub summary: String,
    #[serde(deserialize_with = "de::vec")]
    pub evidence: Vec<InitiativeEvidence>,
    #[serde(deserialize_with = "de::string")]
    pub at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitiativeSignOff {
    #[serde(deserialize_with = "de::string")]
    pub by: String,
    #[serde(deserialize_with = "de::string")]
    pub at: String,
    #[serde(deserialize_with = "de::string")]
    pub note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Initiative {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub owner: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub status_label: String,
    #[serde(deserialize_with = "de::string")]
    pub tone: String,
    #[serde(deserialize_with = "de::string")]
    pub headline: String,
    #[serde(deserialize_with = "de::vec")]
    pub phases: Vec<InitiativePhase>,
    #[serde(deserialize_with = "de::vec")]
    pub items: Vec<InitiativeItem>,
    #[serde(deserialize_with = "de::opt")]
    pub signed_off: Option<InitiativeSignOff>,
    #[serde(deserialize_with = "de::vec")]
    pub proof: Vec<InitiativeEvidence>,
    #[serde(deserialize_with = "de::opt")]
    pub latest: Option<InitiativeEvent>,
    #[serde(deserialize_with = "de::vec")]
    pub events: Vec<InitiativeEvent>,
}

/// Who owns an initiative when nobody was named.
pub const NO_OWNER: &str = "Unassigned";
pub const IN_FLIGHT_HEADING: &str = "In flight";
pub const IN_FLIGHT_HINT: &str = "What’s moving, what needs a check, and what’s still open.";
pub const IN_FLIGHT_EMPTY: &str = "Nothing in flight";
pub const IN_FLIGHT_EMPTY_HINT: &str = "Open outcomes will appear here as the PM tracks them.";
pub const IN_FLIGHT_LOADING: &str = "Loading in-flight work…";
pub const IN_FLIGHT_ERROR: &str = "Couldn’t load in-flight work";
/// "Done (3)": the collapsed archive under an initiative's open items.
pub fn done_items_label(count: usize) -> String {
    format!("Done ({count})")
}

pub const RECENTLY_SIGNED_OFF: &str = "Recently signed off";
pub const ALL_IN_FLIGHT: &str = "‹ All in flight";
pub const LATEST_PM_UPDATE: &str = "Latest PM update";

impl Initiative {
    pub fn is_signed_off(&self) -> bool {
        self.status == "signed_off"
    }

    /// Every phase is complete with evidence; only a person may sign it off.
    pub fn ready_for_sign_off(&self) -> bool {
        self.status == "ready"
    }

    pub fn owner_label(&self) -> &str {
        if self.owner.is_empty() {
            NO_OWNER
        } else {
            &self.owner
        }
    }

    /// The composer text "Ask PM" starts with: this outcome, in context.
    pub fn ask_pm_draft(&self) -> String {
        format!("About “{}” ({}): ", self.title, self.status_label.to_lowercase())
    }

    /// "Today, 15:20 · You signed off".
    pub fn sign_off_line(&self, now: i64) -> Option<String> {
        let signed = self.signed_off.as_ref()?;
        Some(format!("{} · {} signed off", day_label(&signed.at, now), signed.by))
    }

    /// The change before the sign-off, as a quieter caption.
    pub fn previous_change(&self) -> Option<&InitiativeEvent> {
        self.events.iter().find(|event| !event.summary.contains("signed off"))
    }
}

impl InitiativeEvent {
    /// "Today, 09:42 · Project manager".
    pub fn caption(&self, now: i64) -> String {
        format!("{} · {}", day_label(&self.at, now), self.actor_name)
    }

    /// What the change linked, or what it did when it linked nothing.
    pub fn headline(&self) -> String {
        self.evidence.first().map_or_else(|| self.summary.clone(), |evidence| evidence.label.clone())
    }
}

/// "Today, 09:42" for today, "Nov 20 · 02:19" before, in local time.
pub fn day_label(iso: &str, now: i64) -> String {
    let Some(at) = parse_iso_seconds(iso) else {
        return String::new();
    };
    day_label_at_offset(at, now, local_offset_seconds(at))
}

fn day_label_at_offset(at: i64, now: i64, offset: i64) -> String {
    if (at + offset).div_euclid(86_400) == (now + offset).div_euclid(86_400) {
        format!("Today, {}", clock_at_offset(at, offset))
    } else {
        day_clock_at_offset(at, offset)
    }
}

/// The panel's two groups: what is still open, then what was signed off.
pub fn split(initiatives: &[Initiative]) -> (Vec<&Initiative>, Vec<&Initiative>) {
    initiatives.iter().partition(|initiative| !initiative.is_signed_off())
}

/// "5 open", beside the heading.
pub fn open_label(initiatives: &[Initiative]) -> String {
    format!("{} open", split(initiatives).0.len())
}

/// The `initiative.edit` payload that signs one off.
pub fn sign_off_payload(project_id: &str, initiative_id: &str) -> serde_json::Value {
    json!({ "projectId": project_id, "change": { "operation": "sign_off", "initiativeId": initiative_id } })
}

#[cfg(test)]
mod tests {
    #[test]
    fn done_and_cancelled_items_are_closed() {
        let item = |state: &str| -> InitiativeItem { serde_json::from_value(json!({ "state": state })).unwrap() };
        assert!(item("done").is_closed() && item("cancelled").is_closed());
        assert!(!item("open").is_closed() && !item("watching").is_closed());
        assert_eq!(done_items_label(3), "Done (3)");
    }

    use super::*;

    fn sample() -> Vec<Initiative> {
        serde_json::from_value(json!([
            {"id":"init_1","title":"API rate limiting","owner":"Platform","status":"needs_check","statusLabel":"Needs a check","tone":"attention",
             "headline":"Retry path still unverified",
             "items":[{"id":"i1","kind":"check","kindLabel":"Check","title":"Retry-path regression","owner":"QA","state":"open","stateLabel":"Open","tone":"attention"},
                      {"id":"i2","kind":"ticket","kindLabel":"Ticket","title":"Rate-limit the public API","owner":"","taskId":"t1","state":"done","stateLabel":"Done","tone":"good"}],
             "latest":{"actorKind":"pm","actorName":"Project manager","summary":"Completed implementation","evidence":[{"kind":"run","label":"Run #184 · API checks passed"}],"at":"2026-11-30T09:42:00.000Z"}},
            {"id":"init_2","title":"Safer notes export","owner":"","status":"signed_off","statusLabel":"Signed off","tone":"good",
             "signedOff":{"by":"You","at":"2026-11-29T15:20:00.000Z","note":""},
             "events":[{"actorName":"You","summary":"You signed off","at":"2026-11-29T15:20:00.000Z"},{"actorName":"Project manager","summary":"Checked off \"Remove the old export flag\"","at":"2026-11-29T14:10:00.000Z"}]}
        ]))
        .unwrap()
    }

    #[test]
    fn the_panel_groups_open_work_before_signed_off_work() {
        let list = sample();
        let (open, done) = split(&list);
        assert_eq!(open.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["API rate limiting"]);
        assert_eq!(done.len(), 1);
        assert_eq!(open_label(&list), "1 open");
    }

    #[test]
    fn rows_name_kind_owner_and_the_latest_evidence() {
        let list = sample();
        assert_eq!(list[0].items[0].caption(), "Check · QA");
        assert_eq!(list[0].items[1].caption(), "Ticket");
        assert_eq!(list[1].owner_label(), NO_OWNER);
        let latest = list[0].latest.as_ref().unwrap();
        assert_eq!(latest.headline(), "Run #184 · API checks passed");
        assert_eq!(list[0].ask_pm_draft(), "About “API rate limiting” (needs a check): ");
        assert_eq!(list[1].previous_change().unwrap().actor_name, "Project manager");
    }

    #[test]
    fn times_read_as_today_or_a_date() {
        let at = parse_iso_seconds("2026-11-30T09:42:00.000Z").unwrap();
        assert_eq!(day_label_at_offset(at, at + 3600, 0), "Today, 09:42");
        assert_eq!(day_label_at_offset(at, at + 86_400 * 2, 0), "Nov 30 · 09:42");
    }

    #[test]
    fn signing_off_is_one_initiative_edit() {
        assert_eq!(
            sign_off_payload("p1", "init_1"),
            json!({"projectId":"p1","change":{"operation":"sign_off","initiativeId":"init_1"}})
        );
    }
}
