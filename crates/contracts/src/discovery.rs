//! Discovery: the parts of `packages/contracts/src/discovery.ts` Rust reads.

/// The approval a blocked discovery opens: the agent's request for the access
/// it named. Its run holds until the user answers it, and the answer goes
/// back to the agent.
pub const DISCOVERY_ACCESS_ACTION: &str = "discovery_access";

/// The approval an options record opens: the approaches discovery found,
/// shown inline in the workstream. The run holds until the user chooses one
/// (or writes their own), and the choice goes back to the agent.
pub const DISCOVERY_CHOICE_ACTION: &str = "discovery_choice";

/// The most approaches one discovery offers to choose from.
pub const DISCOVERY_OPTIONS_MAX: i64 = 6;

/// The longest text an option field, or the user's own approach, may be.
pub const DISCOVERY_OPTION_TEXT_MAX: i64 = 2000;
