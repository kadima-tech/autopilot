//! The one definition of "needs action": each variant, what a person can do about it, and every wait of a
//! ticket or workstream as one record. The ticket, Engineering, the board, the sidebar and the PM read this;
//! none derives the state itself.

use serde_json::{json, Value};

use crate::discovery::{discovery_attention, DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION, DISCOVERY_OPEN_STATUSES};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    OpenQuestion,
    Options,
    SplitProposed,
    MissingAccess,
    Failed,
    Approval,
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
    Discard,
    Approve,
    RequestChanges,
}

impl Action {
    pub const ALL: [Action; 10] = [
        Action::Answer,
        Action::Choose,
        Action::ReviewSplit,
        Action::ConnectAccess,
        Action::Retry,
        Action::ViewLog,
        Action::ProceedAnyway,
        Action::Discard,
        Action::Approve,
        Action::RequestChanges,
    ];

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.key() == key)
    }

    pub fn key(self) -> &'static str {
        match self {
            Action::Answer => "answer",
            Action::Choose => "choose",
            Action::ReviewSplit => "review_split",
            Action::ConnectAccess => "connect_access",
            Action::Retry => "retry",
            Action::ViewLog => "view_log",
            Action::ProceedAnyway => "proceed_anyway",
            Action::Discard => "discard",
            Action::Approve => "approve",
            Action::RequestChanges => "request_changes",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Answer => "Answer",
            Action::Choose => "Choose",
            Action::ReviewSplit => "Review split",
            Action::ConnectAccess => "Connect access",
            Action::Retry => "Retry",
            Action::ViewLog => "View log",
            Action::ProceedAnyway => "Proceed anyway",
            Action::Discard => "Discard unpushed commits",
            Action::Approve => "Approve",
            Action::RequestChanges => "Request changes",
        }
    }
}

impl Variant {
    pub const ALL: [Variant; 7] = [
        Variant::OpenQuestion,
        Variant::Options,
        Variant::SplitProposed,
        Variant::MissingAccess,
        Variant::Failed,
        Variant::Approval,
        Variant::ProceedAnyway,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Variant::OpenQuestion => "open_question",
            Variant::Options => "options",
            Variant::SplitProposed => "split_proposed",
            Variant::MissingAccess => "missing_access",
            Variant::Failed => "failed",
            Variant::Approval => "approval",
            Variant::ProceedAnyway => "proceed_anyway",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|variant| variant.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Variant::OpenQuestion => "Answer a question",
            Variant::Options => "Choose an option",
            Variant::SplitProposed => "Review proposed split",
            Variant::MissingAccess => "Missing access",
            Variant::Failed => "Failed",
            Variant::Approval => "Approval needed",
            Variant::ProceedAnyway => "Proceed anyway?",
        }
    }

    /// Everything a person may do about this variant, primary first; [`NeedsAction::actions`] is the
    /// subset one wait offers.
    pub fn actions(self) -> &'static [Action] {
        match self {
            Variant::OpenQuestion => &[Action::Answer],
            Variant::Options => &[Action::Choose],
            Variant::SplitProposed => &[Action::ReviewSplit, Action::ProceedAnyway],
            Variant::MissingAccess => &[Action::ConnectAccess, Action::Retry, Action::Discard],
            Variant::Failed => &[Action::Retry, Action::ViewLog, Action::ProceedAnyway, Action::Discard],
            Variant::Approval => &[Action::Approve, Action::RequestChanges],
            Variant::ProceedAnyway => &[Action::ProceedAnyway],
        }
    }

    /// The variant an open discovery state asks for; `failed` is a discovery that could not run.
    pub fn of_discovery(status: &str, failed: bool) -> Option<Self> {
        Some(match (status, failed) {
            ("blocked", _) => Variant::MissingAccess,
            ("needs_human", true) => Variant::Failed,
            ("needs_human", false) => Variant::ProceedAnyway,
            ("split_proposed", _) => Variant::SplitProposed,
            ("options_proposed", _) => Variant::Options,
            _ => return None,
        })
    }
}

/// One attention item a workstream holds, as the control plane derived it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wait {
    pub workstream: String,
    pub id: String,
    pub kind: String,
    pub action: String,
    /// Empty when the item is not an approval.
    pub approval_action: String,
    pub dedupe_key: String,
    pub title: String,
    pub detail: String,
}

impl Wait {
    pub fn of_json(workstream: &str, attention: &Value) -> Self {
        let text = |key: &str| attention.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self {
            workstream: workstream.to_owned(),
            id: text("id"),
            kind: text("kind"),
            action: text("action"),
            approval_action: text("approvalAction"),
            dedupe_key: text("dedupeKey"),
            title: text("title"),
            detail: text("detail"),
        }
    }

    pub fn is_discovery(&self) -> bool {
        self.dedupe_key.starts_with("discovery:")
            || matches!(self.approval_action.as_str(), DISCOVERY_ACCESS_ACTION | DISCOVERY_CHOICE_ACTION)
    }

    /// The open discovery state a discovery clarification stands for, read from the title the server gave it.
    fn discovery_status(&self) -> Option<&'static str> {
        if !self.dedupe_key.starts_with("discovery:") {
            return None;
        }
        DISCOVERY_OPEN_STATUSES
            .iter()
            .copied()
            .find(|status| discovery_attention(status).is_some_and(|(title, _)| title == self.title))
    }

    pub fn variant(&self) -> Variant {
        match self.approval_action.as_str() {
            DISCOVERY_ACCESS_ACTION => return Variant::MissingAccess,
            DISCOVERY_CHOICE_ACTION => return Variant::Options,
            _ => {}
        }
        if self.dedupe_key.starts_with("discovery:") {
            return self.discovery_status().and_then(|status| Variant::of_discovery(status, false)).unwrap_or(Variant::OpenQuestion);
        }
        match (self.kind.as_str(), self.action.as_str()) {
            ("approval", _) => Variant::Approval,
            (_, "push") => Variant::MissingAccess,
            ("failure", _) | (_, "retry" | "discard") => Variant::Failed,
            _ => Variant::OpenQuestion,
        }
    }
}

/// An open discovery on a ticket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryWait {
    pub status: String,
    pub failed: bool,
    pub label: String,
}

/// A workstream of a ticket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskRun {
    pub id: String,
    pub title: String,
    pub status: String,
    pub updated_at: String,
}

/// What a ticket's needs-action list is read from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskState {
    /// Only while discovery is open.
    pub discovery: Option<DiscoveryWait>,
    /// The label of an investigation that cannot reach where the failure happens.
    pub investigation_blocked: Option<String>,
    pub workstreams: Vec<TaskRun>,
    /// Every attention item of the ticket's open workstreams.
    pub waits: Vec<Wait>,
}

impl TaskState {
    /// From a project task view and the workstream views that hold its attention items.
    pub fn of_json(task: &Value, workstreams: &[Value]) -> Self {
        let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let design = text(task, "kind") == "design";
        let discovery = task
            .get("discovery")
            .filter(|discovery| !design && crate::js::truthy(discovery.get("open")))
            .map(|discovery| DiscoveryWait {
                status: text(discovery, "status"),
                failed: crate::js::truthy(discovery.get("failed")),
                label: text(discovery, "label"),
            });
        let investigation_blocked = task
            .get("investigation")
            .filter(|investigation| !design && text(investigation, "status") == "blocked")
            .map(|investigation| text(investigation, "label"));
        let runs: Vec<TaskRun> = task
            .get("workstreams")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|ws| TaskRun {
                id: text(ws, "id"),
                title: text(ws, "title"),
                status: text(ws, "status"),
                updated_at: text(ws, "updatedAt"),
            })
            .collect();
        let waits = workstreams
            .iter()
            .filter(|ws| !crate::js::truthy(ws.get("archived")) && runs.iter().any(|run| run.id == text(ws, "id")))
            .flat_map(|ws| {
                let id = text(ws, "id");
                ws.get("attentions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(move |attention| Wait::of_json(&id, attention))
            })
            .collect();
        Self { discovery, investigation_blocked, workstreams: runs, waits }
    }
}

/// What a person has to do about one wait.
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
    /// What this wait offers, from [`Variant::actions`], primary first.
    pub actions: Vec<Action>,
}

pub const INVESTIGATION_BLOCKED_NEEDED: &str =
    "Supply the access named below, then start the ticket again. The investigation runs again before any fix.";

fn discovery_needed(status: &str, failed: bool) -> &'static str {
    match (status, failed) {
        ("blocked", _) => "The run waits for the access named below. Answer its request in the run: give the access, or tell the agent what to do instead. Nothing is implemented until discovery can inspect.",
        ("needs_human", true) => "Discovery could not run. Read its log, then proceed anyway or start the ticket again. Nothing is implemented until you do.",
        ("needs_human", false) => "Proceed anyway, or start the ticket again to re-run discovery. Nothing is implemented until you do.",
        ("split_proposed", _) => "Review the proposed split, or accept the risk and proceed. Nothing is implemented until you do.",
        _ => "Choose one of the approaches, or write your own. Nothing is implemented until you do.",
    }
}

/// Which of the variant's actions this wait can take.
fn offered(variant: Variant, wait: Option<&Wait>, discovery: bool) -> Vec<Action> {
    let action = wait.map_or("", |wait| wait.action.as_str());
    variant
        .actions()
        .iter()
        .copied()
        .filter(|offer| match offer {
            Action::Retry => matches!(action, "retry" | "push"),
            Action::ViewLog => wait.is_none_or(|wait| !wait.workstream.is_empty()) && action != "discard" && action != "push",
            Action::ProceedAnyway => discovery,
            Action::Discard => matches!(action, "discard" | "push"),
            Action::ConnectAccess => true,
            _ => true,
        })
        .collect()
}

impl NeedsAction {
    pub fn of_wait(wait: &Wait) -> Self {
        let variant = wait.variant();
        Self {
            variant,
            headline: wait.title.clone(),
            needed: wait.detail.clone(),
            workstream: (!wait.workstream.is_empty()).then(|| wait.workstream.clone()),
            attention: (!wait.id.is_empty()).then(|| wait.id.clone()),
            gates_work: false,
            actions: offered(variant, Some(wait), wait.is_discovery()),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "variant": self.variant.key(),
            "label": self.variant.label(),
            "headline": self.headline,
            "needed": self.needed,
            "workstreamId": self.workstream,
            "attentionId": self.attention,
            "gatesWork": self.gates_work,
            "actions": self.actions.iter().map(|action| action.key()).collect::<Vec<_>>(),
        })
    }
}

/// Everything that waits on a person for this ticket, one item per wait, gates first. A discovery item
/// points at the run that asked; nothing is listed twice.
pub fn of_task(task: &TaskState) -> Vec<NeedsAction> {
    let newest = || task.workstreams.iter().max_by(|a, b| a.updated_at.cmp(&b.updated_at)).map(|ws| ws.id.clone());
    let mut list = Vec::new();
    if let Some(discovery) = &task.discovery {
        let variant = Variant::of_discovery(&discovery.status, discovery.failed).unwrap_or(Variant::OpenQuestion);
        let asked = task
            .waits
            .iter()
            .filter(|wait| wait.is_discovery())
            .max_by_key(|wait| !wait.approval_action.is_empty());
        list.push(NeedsAction {
            variant,
            headline: discovery.label.clone(),
            needed: discovery_needed(&discovery.status, discovery.failed).to_owned(),
            workstream: asked.map(|wait| wait.workstream.clone()).or_else(newest),
            attention: asked.map(|wait| wait.id.clone()),
            gates_work: true,
            actions: offered(variant, asked, true),
        });
    }
    if let Some(label) = &task.investigation_blocked {
        list.push(NeedsAction {
            variant: Variant::MissingAccess,
            headline: label.clone(),
            needed: INVESTIGATION_BLOCKED_NEEDED.to_owned(),
            workstream: newest(),
            attention: None,
            gates_work: true,
            actions: vec![Action::ConnectAccess],
        });
    }
    let discovery_open = task.discovery.is_some();
    list.extend(
        task.waits
            .iter()
            .filter(|wait| !(discovery_open && wait.is_discovery()))
            .map(NeedsAction::of_wait),
    );
    for ws in task.workstreams.iter().filter(|ws| ws.status == "failed") {
        if task.waits.iter().any(|wait| wait.workstream == ws.id && wait.variant() == Variant::Failed) {
            continue;
        }
        list.push(NeedsAction {
            variant: Variant::Failed,
            headline: format!("Run failed: {}", ws.title),
            needed: "Open the run to see why, then retry it or ask the project manager.".into(),
            workstream: Some(ws.id.clone()),
            attention: None,
            gates_work: false,
            actions: vec![Action::ViewLog],
        });
    }
    list
}

/// The state that holds the ticket back, if any.
pub fn gate(task: &TaskState) -> Option<NeedsAction> {
    of_task(task).into_iter().find(|item| item.gates_work)
}

/// Every wait of one workstream, as the sidebar and Activity list them.
pub fn of_workstream(workstream: &str, attentions: &[Value]) -> Vec<NeedsAction> {
    attentions.iter().map(|attention| NeedsAction::of_wait(&Wait::of_json(workstream, attention))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(kind: &str, action: &str, approval: &str, key: &str, title: &str) -> Wait {
        Wait {
            workstream: "w1".into(),
            id: "a1".into(),
            kind: kind.into(),
            action: action.into(),
            approval_action: approval.into(),
            dedupe_key: key.into(),
            title: title.into(),
            detail: String::new(),
        }
    }

    #[test]
    fn every_variant_has_a_unique_key_label_and_actions() {
        let mut keys: Vec<_> = Variant::ALL.iter().map(|v| v.key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Variant::ALL.len());
        assert!(Variant::ALL.iter().all(|v| !v.label().is_empty() && !v.actions().is_empty()));
    }

    #[test]
    fn every_attention_the_server_derives_has_its_variant_and_actions() {
        let of = |w: Wait| (w.variant(), NeedsAction::of_wait(&w).actions);
        assert_eq!(of(wait("approval", "approve", DISCOVERY_ACCESS_ACTION, "approval:a", "x")), (Variant::MissingAccess, vec![Action::ConnectAccess]));
        assert_eq!(of(wait("approval", "approve", DISCOVERY_CHOICE_ACTION, "approval:a", "x")), (Variant::Options, vec![Action::Choose]));
        assert_eq!(of(wait("approval", "approve", "tool", "approval:a", "x")), (Variant::Approval, vec![Action::Approve, Action::RequestChanges]));
        assert_eq!(of(wait("failure", "retry", "", "run-failed:r", "Run failed")), (Variant::Failed, vec![Action::Retry, Action::ViewLog]));
        assert_eq!(of(wait("failure", "push", "", "unpushed-refused:s", "x")), (Variant::MissingAccess, vec![Action::ConnectAccess, Action::Retry, Action::Discard]));
        assert_eq!(of(wait("failure", "discard", "", "unpushed:s", "x")), (Variant::Failed, vec![Action::Discard]));
        for (status, variant, actions) in [
            ("blocked", Variant::MissingAccess, vec![Action::ConnectAccess]),
            ("split_proposed", Variant::SplitProposed, vec![Action::ReviewSplit, Action::ProceedAnyway]),
            ("options_proposed", Variant::Options, vec![Action::Choose]),
            ("needs_human", Variant::ProceedAnyway, vec![Action::ProceedAnyway]),
        ] {
            let (title, _) = discovery_attention(status).unwrap();
            assert_eq!(of(wait("clarification", "answer", "", "discovery:t1", title)), (variant, actions), "{status}");
        }
        assert_eq!(of(wait("clarification", "answer", "", "pm:q", "A question")), (Variant::OpenQuestion, vec![Action::Answer]));
    }

    #[test]
    fn discovery_states_map_to_variants() {
        assert_eq!(Variant::of_discovery("blocked", false), Some(Variant::MissingAccess));
        assert_eq!(Variant::of_discovery("needs_human", true), Some(Variant::Failed));
        assert_eq!(Variant::of_discovery("needs_human", false), Some(Variant::ProceedAnyway));
        assert_eq!(Variant::of_discovery("proceed", false), None);
    }

    fn task() -> Value {
        json!({ "id": "t", "discovery": { "status": "options_proposed", "open": true, "label": "Needs you" },
            "workstreams": [{ "id": "w2", "status": "needs_action", "updatedAt": "9" }, { "id": "w1", "status": "failed", "title": "Run", "updatedAt": "1" }] })
    }

    #[test]
    fn a_discovery_choice_points_at_the_run_that_asked_and_is_not_repeated() {
        let workstreams = [
            json!({ "id": "w1", "attentions": [{ "id": "a1", "kind": "approval", "action": "approve", "approvalAction": "discovery_choice" }] }),
            json!({ "id": "w2", "attentions": [] }),
            json!({ "id": "other", "attentions": [{ "id": "x", "kind": "clarification" }] }),
        ];
        let items = of_task(&TaskState::of_json(&task(), &workstreams));
        let variants: Vec<_> = items.iter().map(|item| item.variant).collect();
        assert_eq!(variants, vec![Variant::Options, Variant::Failed]);
        assert_eq!(items[0].workstream.as_deref(), Some("w1"));
        assert_eq!(items[0].attention.as_deref(), Some("a1"));
        assert!(items[0].gates_work);
        assert_eq!(items[1].workstream.as_deref(), Some("w1"));
    }

    #[test]
    fn every_wait_is_one_item_with_its_own_variant() {
        let task = json!({ "id": "t", "workstreams": [{ "id": "w1" }] });
        let workstreams = [json!({ "id": "w1", "attentions": [
            { "id": "a1", "kind": "approval", "action": "approve", "approvalAction": "tool" },
            { "id": "a2", "kind": "clarification", "action": "answer" },
            { "id": "a3", "kind": "failure", "action": "retry" },
        ] })];
        let variants: Vec<_> = of_task(&TaskState::of_json(&task, &workstreams)).iter().map(|item| item.variant).collect();
        assert_eq!(variants, vec![Variant::Approval, Variant::OpenQuestion, Variant::Failed]);
    }

    #[test]
    fn a_failed_discovery_and_a_blocked_investigation_are_listed() {
        let failed = json!({ "discovery": { "status": "needs_human", "open": true, "failed": true } });
        let item = &of_task(&TaskState::of_json(&failed, &[]))[0];
        assert_eq!((item.variant, item.actions.clone()), (Variant::Failed, vec![Action::ViewLog, Action::ProceedAnyway]));
        let blocked = json!({ "investigation": { "status": "blocked", "label": "Investigation blocked" } });
        assert_eq!(gate(&TaskState::of_json(&blocked, &[])).map(|item| item.variant), Some(Variant::MissingAccess));
        let design = json!({ "kind": "design", "discovery": { "status": "blocked", "open": true } });
        assert!(of_task(&TaskState::of_json(&design, &[])).is_empty());
    }
}
