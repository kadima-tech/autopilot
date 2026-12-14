//! The one definition of "needs action": every variant, its actions, and where it comes from.
//!
//! A ticket, the Engineering timeline, the sidebar and the PM read this; none derives the state itself.

use crate::api::{Attention, Workstream};
use crate::design::ProjectTask;
use crate::planning::discovery::discovery_of;
use crate::planning::investigation;
use crate::present::Tone;
use autopilot_contracts::discovery::{DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION};

pub use autopilot_contracts::needs_action::{Action, Variant};

pub fn tone(variant: Variant) -> Tone {
    match variant {
        Variant::Failed | Variant::OpenQuestion => Tone::Red,
        _ => Tone::Amber,
    }
}

pub fn of_attention_item(item: &Attention) -> Variant {
    Variant::of_attention(&item.kind, &item.action, &item.approval_action, &item.dedupe_key, &item.title)
}

/// One attention item of a workstream that belongs to a ticket.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    pub workstream_id: String,
    pub item: Attention,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsAction {
    pub variant: Variant,
    pub headline: String,
    /// What the person has to do, in a sentence.
    pub needed: String,
    /// The workstream that asked, when there is one to open.
    pub workstream: Option<String>,
    /// The attention entry in that workstream's Activity, when one exists.
    pub attention: Option<String>,
    /// Discovery and investigation hold the ticket back; nothing is implemented.
    pub gates_work: bool,
}

impl NeedsAction {
    pub fn actions(&self) -> &'static [Action] {
        self.variant.actions()
    }

    fn of_waiting(waiting: &Waiting) -> Self {
        Self {
            variant: of_attention_item(&waiting.item),
            headline: waiting.item.title.clone(),
            needed: waiting.item.detail.clone(),
            workstream: Some(waiting.workstream_id.clone()),
            attention: Some(waiting.item.id.clone()),
            gates_work: false,
        }
    }
}

/// The task with what its workstreams wait on, read from the workstream list.
pub fn with_waiting(task: &ProjectTask, workstreams: &[Workstream]) -> ProjectTask {
    let mut task = task.clone();
    task.waiting = workstreams
        .iter()
        .filter(|ws| !ws.archived && task.workstreams.iter().any(|own| own.id == ws.id))
        .flat_map(|ws| ws.attentions.iter().map(|item| Waiting { workstream_id: ws.id.clone(), item: item.clone() }))
        .collect();
    task
}

fn newest_workstream(task: &ProjectTask) -> Option<String> {
    task.workstreams
        .iter()
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .map(|ws| ws.id.clone())
}

fn is_discovery(waiting: &Waiting) -> bool {
    waiting.item.dedupe_key.starts_with("discovery:")
        || matches!(
            waiting.item.approval_action.as_str(),
            DISCOVERY_ACCESS_ACTION | DISCOVERY_CHOICE_ACTION
        )
}

/// Everything that waits on a person for this ticket, one item per wait, gates first.
pub fn of_task(task: &ProjectTask) -> Vec<NeedsAction> {
    let mut list = Vec::new();
    let discovery_wait = task.waiting.iter().find(|waiting| is_discovery(waiting));
    if let Some(discovery) = discovery_of(task).filter(|d| d.open) {
        let variant = Variant::of_discovery(&discovery.status, discovery.failed).unwrap_or(Variant::OpenQuestion);
        let needed = match discovery.status.as_str() {
            "blocked" => "The run waits for the access named below. Answer its request in the run: give the access, or tell the agent what to do instead. Nothing is implemented until discovery can inspect.",
            "needs_human" if discovery.failed => "Discovery could not run. Retry it, or proceed anyway. Nothing is implemented until you do.",
            "needs_human" => "Proceed anyway, or start the ticket again to re-run discovery, under Discovery recommendation. Nothing is implemented until you do.",
            _ => "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do.",
        };
        list.push(NeedsAction {
            variant,
            headline: discovery.label.clone(),
            needed: needed.to_owned(),
            workstream: discovery_wait.map(|w| w.workstream_id.clone()).or_else(|| newest_workstream(task)),
            attention: discovery_wait.map(|w| w.item.id.clone()),
            gates_work: true,
        });
    }
    if let Some(blocked) = investigation::investigation_of(task).filter(|_| investigation::needs_you(task)) {
        list.push(NeedsAction {
            variant: Variant::MissingAccess,
            headline: blocked.label.clone(),
            needed: investigation::BLOCKED_NEEDED.to_owned(),
            workstream: newest_workstream(task),
            attention: None,
            gates_work: true,
        });
    }
    let discovery_open = discovery_of(task).is_some_and(|d| d.open);
    list.extend(
        task.waiting
            .iter()
            .filter(|waiting| !(discovery_open && is_discovery(waiting)))
            .map(NeedsAction::of_waiting),
    );
    for ws in task.workstreams.iter().filter(|ws| ws.status == "failed") {
        if task.waiting.iter().any(|w| w.workstream_id == ws.id && of_attention_item(&w.item) == Variant::Failed) {
            continue;
        }
        list.push(NeedsAction {
            variant: Variant::Failed,
            headline: format!("Run failed: {}", ws.title),
            needed: "Open the run to see why, then retry it or ask the project manager.".into(),
            workstream: Some(ws.id.clone()),
            attention: None,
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

    fn waiting(workstream: &str, item: serde_json::Value) -> Waiting {
        Waiting { workstream_id: workstream.into(), item: serde_json::from_value(item).expect("attention") }
    }

    #[test]
    fn a_discovery_choice_points_at_the_run_that_asked_and_is_not_repeated() {
        let mut t = task(json!({ "id": "t", "status": "in_progress",
            "discovery": { "status": "options_proposed", "open": true, "label": "Needs you \u{b7} Choose an approach" },
            "workstreams": [{ "id": "w2", "status": "needs_action", "updatedAt": "9" }, { "id": "w1", "status": "needs_action", "updatedAt": "1" }] }));
        t.waiting = vec![waiting("w1", json!({ "id": "a1", "kind": "approval", "action": "approve", "approvalId": "p", "approvalAction": "discovery_choice" }))];
        let items = of_task(&t);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].variant, Variant::Options);
        assert_eq!(items[0].workstream.as_deref(), Some("w1"));
        assert_eq!(items[0].attention.as_deref(), Some("a1"));
        assert!(gate(&t).is_some());
    }

    #[test]
    fn every_wait_is_one_item_with_its_own_variant() {
        let mut t = task(json!({ "id": "t", "status": "in_progress", "workstreams": [{ "id": "w1" }, { "id": "w2", "status": "failed", "title": "Run" }] }));
        t.waiting = vec![
            waiting("w1", json!({ "id": "a1", "kind": "approval", "action": "approve", "approvalId": "p", "approvalAction": "tool", "title": "Run it" })),
            waiting("w1", json!({ "id": "a2", "kind": "clarification", "action": "answer", "title": "Which?" })),
        ];
        let variants: Vec<_> = of_task(&t).iter().map(|i| i.variant).collect();
        assert_eq!(variants, vec![Variant::Approval, Variant::OpenQuestion, Variant::Failed]);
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
}
