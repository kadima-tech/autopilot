//! The one definition of "needs action": each variant, what a person can do about it, and how an
//! attention item or a discovery state maps onto it. Every surface and the PM read this.

use crate::discovery::{DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION};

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
    Approve,
    RequestChanges,
}

impl Action {
    pub fn key(self) -> &'static str {
        match self {
            Action::Answer => "answer",
            Action::Choose => "choose",
            Action::ReviewSplit => "review_split",
            Action::ConnectAccess => "connect_access",
            Action::Retry => "retry",
            Action::ViewLog => "view_log",
            Action::ProceedAnyway => "proceed_anyway",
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

    /// `approval_action` is the approval's own action, empty when the item is not an approval.
    pub fn of_attention(kind: &str, action: &str, approval_action: &str) -> Self {
        match (approval_action, kind, action) {
            (DISCOVERY_ACCESS_ACTION, _, _) => Variant::MissingAccess,
            (DISCOVERY_CHOICE_ACTION, _, _) => Variant::Options,
            (_, "approval", _) => Variant::Approval,
            (_, "clarification", _) | (_, _, "answer") => Variant::OpenQuestion,
            (_, "failure", _) | (_, _, "retry" | "push" | "discard") => Variant::Failed,
            _ => Variant::OpenQuestion,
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

    pub fn action_keys(self) -> Vec<&'static str> {
        self.actions().iter().map(|action| action.key()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_has_a_unique_key_label_and_actions() {
        let mut keys: Vec<_> = Variant::ALL.iter().map(|v| v.key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Variant::ALL.len());
        assert!(Variant::ALL.iter().all(|v| !v.label().is_empty() && !v.actions().is_empty()));
    }

    #[test]
    fn a_discovery_approval_is_its_own_variant() {
        assert_eq!(Variant::of_attention("approval", "approve", DISCOVERY_ACCESS_ACTION), Variant::MissingAccess);
        assert_eq!(Variant::of_attention("approval", "approve", DISCOVERY_CHOICE_ACTION), Variant::Options);
        assert_eq!(Variant::of_attention("approval", "approve", "tool"), Variant::Approval);
        assert_eq!(Variant::of_attention("failure", "retry", ""), Variant::Failed);
        assert_eq!(Variant::of_attention("clarification", "answer", ""), Variant::OpenQuestion);
    }

    #[test]
    fn discovery_states_map_to_variants() {
        assert_eq!(Variant::of_discovery("blocked", false), Some(Variant::MissingAccess));
        assert_eq!(Variant::of_discovery("needs_human", true), Some(Variant::Failed));
        assert_eq!(Variant::of_discovery("needs_human", false), Some(Variant::ProceedAnyway));
        assert_eq!(Variant::of_discovery("proceed", false), None);
    }
}
