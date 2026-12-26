use crate::delegations::{DelegationReview, DelegatorKind, ReviewStage};
use crate::design_review::{design_gates, DesignGate};
use crate::needs_action::{Action, NeedsAction, Variant, Wait};
use crate::questions::QuestionOption;
use crate::configuration::ConfigurationRequestView;
use crate::{contract, view};
use serde_json::{Map, Value};

#[contract]
pub enum PendingKind {
    /// An agent may not go on, or start, before the user allows it.
    Approval,
    /// The project manager proposes a change to the project.
    Proposal,
    /// The project manager proposes a ticket for a note.
    Refinement,
    /// An agent asks for a choice, an answer or access.
    Question,
    /// A setting or secret has to be entered.
    Setting,
    /// Work went through review and the last word is a person's.
    Review,
    /// The review agent approved a change, and merging it is the user's.
    ReadyToMerge,
    /// A design is ready for the user's decision.
    Design,
    /// Work failed, stalled or could not leave its computer.
    Failure,
}

/// A chat on one of the surfaces of `/api/chat`.
#[view]
pub struct ChatPointer {
    pub surface: String,
    pub id: String,
}

/// What an item is about; null for what it has none of.
#[view]
pub struct PendingLinks {
    pub workstream_id: Option<String>,
    pub delegation_id: Option<String>,
    pub ticket_id: Option<String>,
    /// The ticket's number in its tracker.
    pub ticket_identifier: Option<String>,
    /// The chat the item stands in.
    pub chat: Option<ChatPointer>,
    pub run_id: Option<String>,
    pub approval_id: Option<String>,
    pub action_id: Option<String>,
    pub configuration_request_id: Option<String>,
    pub design_review_id: Option<String>,
    pub change_url: Option<String>,
    pub change_number: Option<i64>,
}

/// What an approval is for.
#[view]
pub struct PendingApproval {
    pub action: String,
    /// What it covers, as in the `approval.requested` event: the labels of its answers, the approaches of a discovery, the
    /// command of an investigation.
    pub scope: Map<String, Value>,
}

/// Something that waits on the user.
#[view]
pub struct PendingItem {
    /// The same for as long as the item waits.
    pub id: String,
    pub kind: PendingKind,
    pub project_id: String,
    pub project_name: String,
    pub title: String,
    /// The ticket or workstream it is about.
    pub subject: Option<String>,
    pub detail: String,
    pub since: String,
    pub age_seconds: i64,
    pub links: PendingLinks,
    /// What the user can do about it, the main answer first.
    pub actions: Vec<Action>,
    /// For a `question` that offers answers: the `option` of `approval.resolve` is the number of one of them. Any other
    /// answer is its `note`.
    pub options: Vec<QuestionOption>,
    /// For an item with an `approvalId`.
    pub approval: Option<PendingApproval>,
    /// For an item with an `actionId`: the change that is applied, as the `action` of a `PlanningAction`.
    pub proposal: Option<Map<String, Value>>,
    /// For a `setting`: where the value goes and whether it is a secret. Never the value.
    pub setting: Option<ConfigurationRequestView>,
    /// For a `review` and a `ready_to_merge`: what the review agent said, and the rounds before it.
    pub review: Option<DelegationReview>,
    /// For a `review` and a `ready_to_merge`: the commit the forge has the change at. An approval names the one that was read.
    pub head: Option<String>,
    /// The forge has the change at another commit than `review.reviewedHead`.
    pub head_moved: bool,
    /// Why a `ready_to_merge` does not offer `merge`; null when it does.
    pub merge_blocked: Option<String>,
}

#[view]
pub struct PendingFeed {
    /// Oldest first; what waits equally long is ordered by id.
    pub items: Vec<PendingItem>,
    pub count: i64,
}

#[contract]
pub enum HandledDecision {
    Approved,
    Denied,
    Dismissed,
    ChangesRequested,
    Answered,
    Provided,
    Retried,
    Discarded,
    Merged,
    Closed,
    Archived,
    Resolved,
}

/// How the user decided: in the app, or by voice.
#[contract]
pub enum HandledBy {
    User,
    Voice,
}

impl HandledBy {
    pub const USER_ACTOR: &'static str = "local-user";
    pub const VOICE_ACTOR: &'static str = "voice";

    pub fn of_actor(actor: &str) -> Option<Self> {
        match actor {
            Self::USER_ACTOR => Some(HandledBy::User),
            Self::VOICE_ACTOR => Some(HandledBy::Voice),
            _ => None,
        }
    }
}

/// Something the user handled. What the project manager or Autopilot settled is not in the list.
#[view]
pub struct HandledItem {
    /// The id it had while it waited.
    pub id: String,
    pub kind: PendingKind,
    pub project_id: String,
    pub project_name: String,
    pub title: String,
    pub subject: Option<String>,
    pub decision: HandledDecision,
    /// The decision and what came of it, in a few words.
    pub outcome: String,
    pub note: Option<String>,
    pub handled_by: HandledBy,
    pub handled_at: String,
    pub links: PendingLinks,
}

#[view]
pub struct HandledFeed {
    /// Newest first.
    pub items: Vec<HandledItem>,
    /// The `before` of the next page; null on the last one.
    pub next_cursor: Option<String>,
}

#[contract]
pub enum ActivityState {
    /// Its chat is answering, or about to.
    Working,
    /// Agents are at work for it.
    Delegating,
    /// Nothing goes on until the user decides.
    Waiting,
    /// Nothing runs; the text is the state of its latest open initiative.
    Tracking,
}

/// What a project manager is doing or waiting on.
#[view]
pub struct ProjectActivity {
    pub state: ActivityState,
    /// One line.
    pub text: String,
    pub since: String,
    /// The project manager's conversation, when the activity belongs to one.
    pub conversation_id: Option<String>,
}

/// Who handed a workstream's work over.
#[view]
pub struct WorkstreamParent {
    pub delegation_id: String,
    pub kind: DelegatorKind,
    /// The conversation, workstream or MCP client.
    pub id: String,
    /// The conversation's or workstream's title.
    pub title: Option<String>,
    /// The chat that hears how the work ends; null when none does.
    pub chat: Option<ChatPointer>,
}

/// What an approval offers. `rule` is the rule "Always allow" would remember.
pub fn approval_actions(wait: &Wait, rule: Option<&str>) -> (PendingKind, Vec<Action>) {
    if wait.variant() != Variant::Approval {
        return (PendingKind::Question, NeedsAction::of_wait(wait).actions);
    }
    let always = rule.filter(|rule| !rule.is_empty()).map(|_| Action::AlwaysAllow);
    (PendingKind::Approval, std::iter::once(Action::Approve).chain(always).chain([Action::Deny]).collect())
}

/// What a question of an agent offers: one of its options, and an answer in words always.
pub fn question_actions(options: usize) -> Vec<Action> {
    (options > 0).then_some(Action::Choose).into_iter().chain([Action::Answer]).collect()
}

pub fn attention_kind(wait: &Wait) -> PendingKind {
    match wait.kind.as_str() {
        "clarification" => PendingKind::Question,
        _ => PendingKind::Failure,
    }
}

pub fn proposal_kind(action_kind: &str) -> PendingKind {
    if action_kind == "refine_note" { PendingKind::Refinement } else { PendingKind::Proposal }
}

/// What a reviewed change is to the user, by the stage its review ended in.
pub fn review_kind(stage: Option<ReviewStage>) -> PendingKind {
    if stage == Some(ReviewStage::Approved) { PendingKind::ReadyToMerge } else { PendingKind::Review }
}

pub const NO_REVIEWED_HEAD: &str = "The review does not record which commit it approved.";

/// Why an approved change may not be merged, unless its head is the commit that the review read.
pub fn merge_blocked(reviewed_head: Option<&str>, head: Option<&str>) -> Option<String> {
    match (reviewed_head, head) {
        (None, _) => Some(NO_REVIEWED_HEAD.into()),
        (_, None) => Some("The forge has not said yet which commit the change is at.".into()),
        (Some(reviewed), Some(head)) if reviewed != head => Some("The change has commits that the review did not read.".into()),
        _ => None,
    }
}

/// What the user can do about a reviewed change. One that has their approval, or the review agent's, is theirs to merge;
/// any other they approve first, when it is known at which commit it is.
pub fn review_actions(kind: PendingKind, can_merge: bool, can_approve: bool) -> Vec<Action> {
    let first = match kind {
        PendingKind::ReadyToMerge if can_merge => Some(Action::Merge),
        _ => can_approve.then_some(Action::Approve),
    };
    first.into_iter().chain([Action::RequestChanges]).collect()
}

pub fn gate_title(gate: DesignGate) -> &'static str {
    design_gates().iter().find(|known| known.id == gate).map_or("Decide on the design", |known| known.decision.as_str())
}

pub fn gate_actions(gate: DesignGate) -> Vec<Action> {
    vec![if gate == DesignGate::G2 { Action::Choose } else { Action::Approve }, Action::RequestChanges]
}

/// How an attention item ended, from what happened to its workstream when it did.
pub fn attention_decision(kind: PendingKind, happened: &[&str], archived: bool) -> HandledDecision {
    let any = |wanted: &str| happened.contains(&wanted);
    if any("workstream.unpushed.cleared") {
        return HandledDecision::Discarded;
    }
    if kind == PendingKind::Question && (any("attention.resolved") || any("discovery.recorded") || any("run.queued")) {
        return HandledDecision::Answered;
    }
    if any("run.queued") {
        return HandledDecision::Retried;
    }
    if archived { HandledDecision::Archived } else { HandledDecision::Resolved }
}

/// What a proposal came to: its decision, and how applying it went.
pub fn proposal_outcome(action_kind: &str, status: &str, error: Option<&str>) -> (HandledDecision, String) {
    let done = |text: &str| (HandledDecision::Approved, text.to_string());
    match (status, action_kind) {
        ("dismissed", _) => (HandledDecision::Dismissed, "Dismissed".into()),
        ("failed", _) => (HandledDecision::Approved, format!("Approved, but it failed: {}", error.unwrap_or("no reason was given"))),
        (_, "delegate") => done("Agent started"),
        (_, "start_investigation") => done("Investigation started"),
        (_, "create_task" | "refine_note") => done("Ticket saved"),
        (_, "update_task") => done("Ticket updated"),
        _ => done("Approved"),
    }
}

pub fn decision_outcome(decision: HandledDecision) -> &'static str {
    match decision {
        HandledDecision::Approved => "Approved",
        HandledDecision::Denied => "Denied",
        HandledDecision::Dismissed => "Dismissed",
        HandledDecision::ChangesRequested => "Changes requested",
        HandledDecision::Answered => "Answered",
        HandledDecision::Provided => "Value entered",
        HandledDecision::Retried => "Retried",
        HandledDecision::Discarded => "Unpushed commits settled",
        HandledDecision::Merged => "Merged",
        HandledDecision::Closed => "Change request closed",
        HandledDecision::Archived => "Archived",
        HandledDecision::Resolved => "Resolved",
    }
}

pub fn delegating_text(newest: &str, open: usize) -> String {
    match open {
        0 | 1 => newest.to_string(),
        _ => format!("{newest} + {} more", open - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(kind: &str, action: &str, approval: &str) -> Wait {
        Wait { kind: kind.into(), action: action.into(), approval_action: approval.into(), ..Wait::default() }
    }

    #[test]
    fn an_approval_offers_always_allow_only_with_a_rule() {
        let tool = wait("approval", "approve", "tool");
        assert_eq!(approval_actions(&tool, Some("bash:git push")), (PendingKind::Approval, vec![Action::Approve, Action::AlwaysAllow, Action::Deny]));
        assert_eq!(approval_actions(&tool, None), (PendingKind::Approval, vec![Action::Approve, Action::Deny]));
        let choice = wait("approval", "approve", crate::discovery::DISCOVERY_CHOICE_ACTION);
        assert_eq!(approval_actions(&choice, None), (PendingKind::Question, vec![Action::Choose]));
        let question = wait("approval", "approve", crate::questions::AGENT_QUESTION_ACTION);
        assert_eq!(approval_actions(&question, None), (PendingKind::Question, vec![Action::Answer]));
        assert_eq!((question_actions(2), question_actions(0)), (vec![Action::Choose, Action::Answer], vec![Action::Answer]));
    }

    #[test]
    fn an_attention_item_ends_by_what_happened_to_its_work() {
        let decided = |kind, happened: &[&str], archived| attention_decision(kind, happened, archived);
        assert_eq!(decided(PendingKind::Failure, &["attention.resolved", "run.queued"], false), HandledDecision::Retried);
        assert_eq!(decided(PendingKind::Failure, &["workstream.archived"], true), HandledDecision::Archived);
        assert_eq!(decided(PendingKind::Failure, &["workstream.unpushed.cleared"], false), HandledDecision::Discarded);
        assert_eq!(decided(PendingKind::Question, &["attention.resolved"], false), HandledDecision::Answered);
        assert_eq!(decided(PendingKind::Question, &["workstream.archived"], true), HandledDecision::Archived);
    }

    #[test]
    fn an_approved_change_is_there_to_be_merged() {
        assert_eq!(review_kind(Some(ReviewStage::Approved)), PendingKind::ReadyToMerge);
        assert_eq!(review_kind(Some(ReviewStage::NeedsPerson)), PendingKind::Review);
        assert_eq!(review_actions(PendingKind::ReadyToMerge, true, true), [Action::Merge, Action::RequestChanges]);
        assert_eq!(review_actions(PendingKind::ReadyToMerge, false, true), [Action::Approve, Action::RequestChanges]);
        assert_eq!(review_actions(PendingKind::Review, true, true), [Action::Approve, Action::RequestChanges], "merging is the step after approving");
        assert_eq!(review_actions(PendingKind::Review, false, false), [Action::RequestChanges]);
    }

    #[test]
    fn an_approved_change_merges_only_at_the_commit_that_was_reviewed() {
        assert_eq!(merge_blocked(Some("a1"), Some("a1")), None);
        assert!(merge_blocked(Some("a1"), Some("b2")).unwrap().contains("did not read"));
        assert!(merge_blocked(Some("a1"), None).unwrap().contains("not said yet"));
        assert_eq!(merge_blocked(None, Some("b2")).as_deref(), Some(NO_REVIEWED_HEAD));
    }

    #[test]
    fn a_proposal_says_what_came_of_it() {
        assert_eq!(proposal_outcome("delegate", "applied", None), (HandledDecision::Approved, "Agent started".into()));
        assert_eq!(proposal_outcome("delegate", "dismissed", None).0, HandledDecision::Dismissed);
        assert_eq!(proposal_outcome("create_task", "failed", Some("full")).1, "Approved, but it failed: full");
    }

    #[test]
    fn delegated_work_is_one_line() {
        assert_eq!(delegating_text("Add search", 1), "Add search");
        assert_eq!(delegating_text("Add search", 3), "Add search + 2 more");
    }

    #[test]
    fn only_the_users_own_answers_are_theirs() {
        assert_eq!(HandledBy::of_actor("local-user"), Some(HandledBy::User));
        assert_eq!(HandledBy::of_actor("voice"), Some(HandledBy::Voice));
        assert_eq!(HandledBy::of_actor("planning:pconv_1"), None);
        assert_eq!(HandledBy::of_actor("system"), None);
    }
}
