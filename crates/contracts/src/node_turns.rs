//! The result a node turn hands back to the container that queued it (`node-turns.ts`).

use serde_json::Value;

use crate::contract;

#[contract]
pub enum NodeTurnStatus {
    Completed,
    Failed,
    Cancelled,
}

/// What the container's handler receives when the worker finishes.
/// `output` is the JSON file the lease named, parsed and not interpreted.
#[contract]
pub struct NodeTurnResult {
    #[contract(min = 1, max = 80)]
    pub turn_id: String,
    #[contract(min = 1, max = 80)]
    pub project_id: String,
    #[contract(min = 1, max = 160)]
    pub agent: String,
    #[contract(nullable, min = 1, max = 80)]
    pub workstream_id: Option<String>,
    pub status: NodeTurnStatus,
    #[contract(nullable, max = 8000)]
    pub summary: Option<String>,
    #[contract(nullable, max = 8000)]
    pub error: Option<String>,
    #[contract(nullable)]
    pub output: Option<Value>,
}
