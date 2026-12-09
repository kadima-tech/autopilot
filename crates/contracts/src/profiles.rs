//! Profiles: who a request acts as (`profiles.ts`).
//!
//! A profile has a stable id that never changes when it is renamed. Every
//! project, ticket, note, memory, workstream, run, worktree and credential
//! belongs to exactly one (`owner_profile_id`). Not a harness profile: those
//! are harness accounts, and their tables name them `profile_id`.

/// The id of the profile every existing install's data belongs to.
pub const DEFAULT_PROFILE_ID: &str = "profile_default";

/// The default profile's name until an operator renames it.
pub const DEFAULT_PROFILE_NAME: &str = "Default";

/// The request header a client names the profile it acts as with
/// (`PROFILE_HEADER`). Without it an operator request acts as the default
/// profile; an unknown or disabled profile is refused.
pub const PROFILE_HEADER: &str = "x-autopilot-profile";
