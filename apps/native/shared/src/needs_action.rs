//! The client side of the one needs-action definition in `autopilot_contracts::needs_action`: it only hands
//! the shared derivation what this app already loaded, and picks each variant's tone.

use crate::api::{Attention, Workstream};
use crate::design::ProjectTask;
use crate::planning::discovery::discovery_of;
use crate::planning::investigation;
use crate::present::Tone;
use autopilot_contracts::needs_action::{DiscoveryWait, TaskRun, TaskState};

pub use autopilot_contracts::needs_action::{Action, NeedsAction, Variant, Wait};

pub fn tone(variant: Variant) -> Tone {
    match variant {
        Variant::Failed | Variant::OpenQuestion => Tone::Red,
        _ => Tone::Amber,
    }
}

/// The key of a wait's entry in its workstream's Activity timeline.
pub fn entry_key(attention_id: &str) -> String {
    format!("attention:{attention_id}")
}

pub fn wait(workstream: &str, item: &Attention) -> Wait {
    Wait {
        workstream: workstream.to_owned(),
        id: item.id.clone(),
        kind: item.kind.clone(),
        action: item.action.clone(),
        approval_action: item.approval_action.clone(),
        dedupe_key: item.dedupe_key.clone(),
        title: item.title.clone(),
        detail: item.detail.clone(),
    }
}

pub fn of_attention(workstream: &str, item: &Attention) -> NeedsAction {
    NeedsAction::of_wait(&wait(workstream, item))
}

/// Every wait of one workstream, in its order.
pub fn of_workstream(ws: &Workstream) -> Vec<NeedsAction> {
    ws.attentions.iter().map(|item| of_attention(&ws.id, item)).collect()
}

/// The task with what its workstreams wait on, read from the workstream list.
pub fn with_waiting(task: &ProjectTask, workstreams: &[Workstream]) -> ProjectTask {
    let mut task = task.clone();
    task.waiting = workstreams
        .iter()
        .filter(|ws| !ws.archived && task.workstreams.iter().any(|own| own.id == ws.id))
        .flat_map(|ws| ws.attentions.iter().map(|item| wait(&ws.id, item)))
        .collect();
    task
}

fn state(task: &ProjectTask) -> TaskState {
    TaskState {
        discovery: discovery_of(task).filter(|d| d.open).map(|d| DiscoveryWait {
            status: d.status.clone(),
            failed: d.failed,
            label: d.label.clone(),
        }),
        investigation_blocked: investigation::investigation_of(task)
            .filter(|_| investigation::needs_you(task))
            .map(|i| i.label.clone()),
        workstreams: task
            .workstreams
            .iter()
            .map(|ws| TaskRun {
                id: ws.id.clone(),
                title: ws.title.clone(),
                status: ws.status.clone(),
                updated_at: ws.updated_at.clone(),
            })
            .collect(),
        waits: task.waiting.clone(),
    }
}

/// Everything that waits on a person for this ticket, one item per wait, gates first.
pub fn of_task(task: &ProjectTask) -> Vec<NeedsAction> {
    autopilot_contracts::needs_action::of_task(&state(task))
}

/// The state that holds the ticket back, if any.
pub fn gate(task: &ProjectTask) -> Option<NeedsAction> {
    autopilot_contracts::needs_action::gate(&state(task))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task(value: serde_json::Value) -> ProjectTask {
        serde_json::from_value(value).expect("task")
    }

    #[test]
    fn the_client_reads_the_shared_list_from_what_it_loaded() {
        let t = task(json!({ "id": "t", "status": "in_progress",
            "discovery": { "status": "options_proposed", "open": true, "label": "Needs you \u{b7} Choose an approach" },
            "workstreams": [{ "id": "w1", "status": "needs_action" }] }));
        let ws: Workstream = serde_json::from_value(json!({ "id": "w1", "attentions": [
            { "id": "a1", "kind": "approval", "action": "approve", "approvalId": "p", "approvalAction": "discovery_choice" }
        ] }))
        .expect("workstream");
        let t = with_waiting(&t, &[ws]);
        let items = of_task(&t);
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].variant, items[0].attention.as_deref()), (Variant::Options, Some("a1")));
        assert!(gate(&t).is_some());
    }

    #[test]
    fn a_design_ticket_has_no_discovery_gate() {
        let t = task(json!({ "id": "t", "kind": "design", "discovery": { "status": "blocked", "open": true } }));
        assert!(of_task(&t).is_empty());
    }
}
