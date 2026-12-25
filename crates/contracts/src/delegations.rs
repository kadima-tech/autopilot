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

/// `stalled`: it stopped and nothing continues it by itself; the summary says why.
#[contract]
pub enum DelegationOutcome {
    Done,
    Failed,
    Stalled,
    Cancelled,
}

#[view]
pub struct Delegator {
    pub kind: DelegatorKind,
    /// The conversation, workstream or MCP client.
    pub id: String,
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
    /// Newest first.
    pub reports: Vec<AgentReport>,
}
