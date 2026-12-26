use crate::pending::ChatPointer;
use crate::{contract, view};

/// `work` has a branch of its own; an `investigation` answers a question.
#[contract]
pub enum DelegationKind {
    Work,
    Investigation,
}

/// Who handed the work over and hears how it ends: an agent's chat, the workstream of the run that delegated it, or an MCP client.
#[contract]
pub enum DelegatorKind {
    Chat,
    Workstream,
    Client,
}

/// `stalled`: it stopped and nothing continues it by itself; the summary says why. Work that goes to a review agent
/// ends with the review: `approved` (merging is the user's), `out_of_rounds` (the last round still asked for changes) or
/// `needs_person` (the last word is a person's: the review agent approved a high-risk change or did not run the app, or
/// it could not decide).
#[contract]
pub enum DelegationOutcome {
    Done,
    Failed,
    Stalled,
    Cancelled,
    Approved,
    OutOfRounds,
    NeedsPerson,
}

/// Where a finished run's change is on its way through review.
#[contract]
pub enum ReviewStage {
    /// Its change request is being opened.
    Opening,
    /// A review agent has it, or it waits for a computer.
    Reviewing,
    /// The requested changes are on their way to the engineer.
    Returning,
    /// The engineer took the requested changes up.
    Returned,
    Approved,
    OutOfRounds,
    NeedsPerson,
    /// There was no change to review.
    Unreviewed,
    /// Merged, closed or archived before the review decided.
    Settled,
    /// Other work on the branch replaced it.
    Superseded,
}

/// A person's word on a change that went through review.
#[contract]
pub enum PersonDecision {
    /// The change is theirs to merge; nothing is merged by it.
    Approve,
    /// It goes back to the engineer with their comments.
    RequestChanges,
}

/// The latest thing a person decided in a review.
#[view]
pub struct PersonReview {
    pub decision: PersonDecision,
    /// The commit they read; null when they named none.
    pub head: Option<String>,
    pub comments: Option<String>,
    pub decided_at: String,
}

/// The latest review of delegated work.
#[view]
pub struct DelegationReview {
    pub stage: ReviewStage,
    /// Counts from 1; a review that asks for changes ends its round.
    pub round: i64,
    pub max_rounds: i64,
    /// The commit the review read, or the one a person approved after it.
    pub reviewed_head: Option<String>,
    /// What the review agent said, or why it did not decide.
    pub summary: Option<String>,
    pub person: Option<PersonReview>,
    /// The rounds that sent this work back since a person last decided on it, oldest first.
    pub earlier_rounds: Vec<EarlierRound>,
}

/// A round of review that asked for changes.
#[view]
pub struct EarlierRound {
    pub round: i64,
    pub reviewed_head: Option<String>,
    /// The changes it asked for.
    pub summary: Option<String>,
}

#[view]
pub struct Delegator {
    pub kind: DelegatorKind,
    /// The conversation, workstream or MCP client.
    pub id: String,
}

pub const MAX_UPDATE_TEXT: usize = 30_000;

#[contract]
pub enum UpdateAuthor {
    /// The agent that does the work.
    Agent,
    User,
}

/// What the project's PM was told about work that goes on. It ends nothing, and there may be any number of them.
#[view]
pub struct WorkUpdate {
    pub id: String,
    pub author: UpdateAuthor,
    pub text: String,
    /// The run it was sent from, or that was the latest when the user sent it.
    pub run_id: Option<String>,
    pub sent_at: String,
}

/// The answer to an update.
#[view]
pub struct WorkUpdateSent {
    pub update_id: String,
    /// The PM was told this before; nothing was sent again.
    pub duplicate: bool,
    /// The chat that hears it.
    pub chat: ChatPointer,
}

/// How one episode of a delegation ended. There is exactly one per episode.
#[view]
pub struct AgentReport {
    /// Counts from 1; a run started after an ending opens the next one.
    pub episode: i64,
    pub outcome: DelegationOutcome,
    pub summary: String,
    /// Null when the work ended before a run was made for it.
    pub run_id: Option<String>,
    pub reported_at: String,
    /// The work was taken up again after this ending.
    pub superseded: bool,
}

#[view]
pub struct Delegation {
    pub id: String,
    pub project_id: String,
    pub kind: DelegationKind,
    pub title: String,
    pub delegator: Delegator,
    pub ticket_id: Option<String>,
    /// Null until a workstream is made for the work.
    pub workstream_id: Option<String>,
    /// The run that carries the work now, or carried it last.
    pub run_id: Option<String>,
    pub branch: Option<String>,
    pub change_url: Option<String>,
    /// Someone is still working on it, or it waits to start.
    pub open: bool,
    pub created_at: String,
    pub review: Option<DelegationReview>,
    /// Newest first.
    pub reports: Vec<AgentReport>,
    /// What was said about it while it went on, newest first.
    #[contract(default)]
    pub updates: Vec<WorkUpdate>,
}
