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

/// The tables whose rows belong to one profile directly, each with an
/// `owner_profile_id` (`database/migrations.sql`). Everything else hangs off
/// one of these and belongs to the same profile through it.
pub const PROFILE_OWNED_TABLES: &[&str] = &[
    "projects",
    "project_tasks",
    "project_notes",
    "memories",
    "workstreams",
    "tasks",
    "runs",
    "worktrees",
    "harness_profiles",
    "harness_credentials",
    "broker_accounts",
    "credential_vaults",
];

/// The header the control plane sets, on a request it relays to the plugin
/// host, to the profile the caller's credentials act as. Any value a client
/// sent is replaced, so a plugin route can trust it.
pub const PROFILE_HEADER: &str = "x-autopilot-profile";
