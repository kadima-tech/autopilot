//! The one definition of "needs action": every variant, its actions, and where it comes from.
//!
//! A ticket, the Engineering timeline, the sidebar and the PM read this; none derives the state itself.

use crate::api::Attention;
use crate::design::ProjectTask;
use crate::planning::discovery::discovery_of;
use crate::planning::investigation;
use crate::present::{plural, Tone};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// A worker asked something and waits for the answer.
    OpenQuestion,
    /// Discovery found several ways to solve it; one must be chosen.
    Options,
    /// Discovery proposes splitting the ticket.
    SplitProposed,
    /// The run cannot inspect something: access or credentials are missing.
    MissingAccess,
    /// A run, or discovery itself, failed.
    Failed,
    /// A tool call or execution waits for approval.
    Approval,
    /// Discovery could not settle it; the person may continue regardless.
    ProceedAnyway,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Answer,
    Choose,
    ReviewSplit,
    ConnectAccess,
    Retry,
    ViewLog,
    ProceedAnyway,
    Approve,
    RequestChanges,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::Answer => "Answer",
            Action::Choose => "Choose",
            Action::ReviewSplit => "Review split",
            Action::ConnectAccess => "Add access",
            Action::Retry => "Retry",
            Action::ViewLog => "View log",
            Action::ProceedAnyway => "Proceed anyway",
            Action::Approve => "Approve",
            Action::RequestChanges => "Request changes",
        }
    }
}

impl Variant {
    pub fn label(self) -> &'static str {
        match self {
            Variant::OpenQuestion => "Answer a question",
            Variant::Options => "Choose an option",
            Variant::SplitProposed => "Review proposed split",
            Variant::MissingAccess => "Missing access",
            Variant::Failed => "Run failed",
            Variant::Approval => "Approval needed",
            Variant::ProceedAnyway => "Proceed anyway?",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Variant::Failed | Variant::OpenQuestion => Tone::Red,
            _ => Tone::Amber,
        }
    }

    /// What a person can do about it, primary first.
    pub fn actions(self) -> &'static [Action] {
        match self {
            Variant::OpenQuestion => &[Action::Answer],
            Variant::Options => &[Action::Choose],
            Variant::SplitProposed => &[Action::ReviewSplit],
            Variant::MissingAccess => &[Action::ConnectAccess, Action::Retry],
            Variant::Failed => &[Action::Retry, Action::ViewLog, Action::ProceedAnyway],
            Variant::Approval => &[Action::Approve, Action::RequestChanges],
            Variant::ProceedAnyway => &[Action::ProceedAnyway, Action::Retry],
        }
    }

    /// The variant of a workstream attention item the server derived.
    pub fn of_attention(item: &Attention) -> Self {
        match (item.kind.as_str(), item.action.as_str()) {
            ("approval", _) => Variant::Approval,
            ("clarification", _) | (_, "answer") => Variant::OpenQuestion,
            ("failure", _) | (_, "retry" | "push" | "discard") => Variant::Failed,
            _ => Variant::OpenQuestion,
        }
    }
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
        let variant = Variant::of_attention(item);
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
        let (variant, needed) = match discovery.status.as_str() {
            "blocked" => (Variant::MissingAccess, "The run waits for the access named below. Answer its request in the run: give the access, or tell the agent what to do instead. Nothing is implemented until discovery can inspect."),
            "needs_human" if discovery.failed => (Variant::Failed, "Discovery could not run. Retry it, or proceed anyway. Nothing is implemented until you do."),
            "needs_human" => (Variant::ProceedAnyway, "Proceed anyway, or start the ticket again to re-run discovery, under Discovery recommendation. Nothing is implemented until you do."),
            "split_proposed" => (Variant::SplitProposed, "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do."),
            "options_proposed" => (Variant::Options, "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do."),
            _ => (Variant::OpenQuestion, "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do."),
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
    fn every_variant_has_actions_and_a_label() {
        for v in [
            Variant::OpenQuestion, Variant::Options, Variant::SplitProposed, Variant::MissingAccess,
            Variant::Failed, Variant::Approval, Variant::ProceedAnyway,
        ] {
            assert!(!v.actions().is_empty());
            assert!(!v.label().is_empty());
        }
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
        assert_eq!(Variant::of_attention(&item("approval", "")), Variant::Approval);
        assert_eq!(Variant::of_attention(&item("failure", "retry")), Variant::Failed);
        assert_eq!(Variant::of_attention(&item("clarification", "answer")), Variant::OpenQuestion);
    }
}
