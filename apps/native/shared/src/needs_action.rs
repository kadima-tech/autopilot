//! The one definition of "needs action": every variant, its actions, and where it comes from.
//!
//! A ticket, the Engineering timeline, the sidebar and the PM read this; none derives the state itself.

use crate::api::Attention;
use crate::design::ProjectTask;
use crate::planning::discovery::discovery_of;
use crate::planning::investigation;
use crate::present::{plural, Tone};

pub use autopilot_contracts::needs_action::{Action, Variant};

pub fn tone(variant: Variant) -> Tone {
    match variant {
        Variant::Failed | Variant::OpenQuestion => Tone::Red,
        _ => Tone::Amber,
    }
}

pub fn of_attention_item(item: &Attention) -> Variant {
    Variant::of_attention(&item.kind, &item.action, &item.approval_action)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsAction {
    pub variant: Variant,
    pub headline: String,
    /// What the person has to do, in a sentence.
    pub needed: String,
    /// The workstream that asked, when there is one to open.
    pub workstream: Option<String>,
    /// Discovery and investigation hold the ticket back; nothing is implemented.
    pub gates_work: bool,
}

impl NeedsAction {
    pub fn of_attention(item: &Attention, workstream: &str) -> Self {
        let variant = of_attention_item(item);
        Self {
            variant,
            headline: item.title.clone(),
            needed: item.detail.clone(),
            workstream: Some(workstream.to_owned()),
            gates_work: false,
        }
    }
}

/// The workstream a ticket-level question belongs to: the one waiting, else the newest.
fn asking_workstream(task: &ProjectTask) -> Option<String> {
    task.workstreams
        .iter()
        .find(|ws| ws.status == "needs_action")
        .or_else(|| task.workstreams.iter().max_by(|a, b| a.updated_at.cmp(&b.updated_at)))
        .map(|ws| ws.id.clone())
}

/// Everything that waits on a person for this ticket, gates first.
pub fn of_task(task: &ProjectTask) -> Vec<NeedsAction> {
    let mut list = Vec::new();
    let asking = asking_workstream(task);
    if let Some(discovery) = discovery_of(task).filter(|d| d.open) {
        let variant = Variant::of_discovery(&discovery.status, discovery.failed).unwrap_or(Variant::OpenQuestion);
        let needed = match discovery.status.as_str() {
            "blocked" => "The run waits for the access named below. Answer its request in the run: give the access, or tell the agent what to do instead. Nothing is implemented until discovery can inspect.",
            "needs_human" if discovery.failed => "Discovery could not run. Retry it, or proceed anyway. Nothing is implemented until you do.",
            "needs_human" => "Proceed anyway, or start the ticket again to re-run discovery, under Discovery recommendation. Nothing is implemented until you do.",
            "split_proposed" => "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do.",
            "options_proposed" => "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do.",
            _ => "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do.",
        };
        list.push(NeedsAction {
            variant,
            headline: discovery.label.clone(),
            needed: needed.to_owned(),
            workstream: asking.clone(),
            gates_work: true,
        });
    }
    if let Some(blocked) = investigation::investigation_of(task).filter(|_| investigation::needs_you(task)) {
        list.push(NeedsAction {
            variant: Variant::MissingAccess,
            headline: blocked.label.clone(),
            needed: investigation::BLOCKED_NEEDED.to_owned(),
            workstream: asking.clone(),
            gates_work: true,
        });
    }
    for ws in task.workstreams.iter().filter(|ws| ws.status == "failed") {
        list.push(NeedsAction {
            variant: Variant::Failed,
            headline: format!("Run failed: {}", ws.title),
            needed: "Open the run to see why, then retry it or ask the project manager.".into(),
            workstream: Some(ws.id.clone()),
            gates_work: false,
        });
    }
    let n = task.progress.needs_action;
    if n > 0 {
        list.push(NeedsAction {
            variant: Variant::OpenQuestion,
            headline: format!("{n} sub-task{} need{} you", plural(n), if n == 1 { "s" } else { "" }),
            needed: "A worker is waiting for an answer, an approval or configuration.".into(),
            workstream: task
                .workstreams
                .iter()
                .find(|ws| ws.status == "needs_action")
                .map(|ws| ws.id.clone()),
            gates_work: false,
        });
    }
    list
}

/// The state that holds the ticket back, if any.
pub fn gate(task: &ProjectTask) -> Option<NeedsAction> {
    of_task(task).into_iter().find(|item| item.gates_work)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task(value: serde_json::Value) -> ProjectTask {
        serde_json::from_value(value).expect("task")
    }

    #[test]
    fn discovery_options_name_the_asking_workstream() {
        let t = task(json!({ "id": "t", "status": "in_progress",
            "discovery": { "status": "options_proposed", "open": true, "label": "Needs you · Choose an approach" },
            "workstreams": [{ "id": "w1", "status": "needs_action", "updatedAt": "1" }] }));
        let items = of_task(&t);
        assert_eq!(items[0].variant, Variant::Options);
        assert_eq!(items[0].workstream.as_deref(), Some("w1"));
        assert!(gate(&t).is_some());
    }

    #[test]
    fn a_failed_discovery_is_a_failure_and_blocked_is_missing_access() {
        let failed = task(json!({ "id": "t", "discovery": { "status": "needs_human", "open": true, "failed": true } }));
        assert_eq!(of_task(&failed)[0].variant, Variant::Failed);
        let blocked = task(json!({ "id": "t", "discovery": { "status": "blocked", "open": true } }));
        assert_eq!(of_task(&blocked)[0].variant, Variant::MissingAccess);
        let anyway = task(json!({ "id": "t", "discovery": { "status": "needs_human", "open": true } }));
        assert_eq!(of_task(&anyway)[0].variant, Variant::ProceedAnyway);
    }

    #[test]
    fn attention_items_map_to_variants() {
        let item = |kind: &str, action: &str| Attention { kind: kind.into(), action: action.into(), ..Default::default() };
        assert_eq!(of_attention_item(&item("approval", "")), Variant::Approval);
        assert_eq!(of_attention_item(&item("failure", "retry")), Variant::Failed);
        assert_eq!(of_attention_item(&item("clarification", "answer")), Variant::OpenQuestion);
    }
}
