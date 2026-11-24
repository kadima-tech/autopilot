//! Discovery: the parts of `packages/contracts/src/discovery.ts` Rust reads.

/// The approval a blocked discovery opens: the agent's request for the access
/// it named. Its run holds until the user answers it, and the answer goes
/// back to the agent.
pub const DISCOVERY_ACCESS_ACTION: &str = "discovery_access";
