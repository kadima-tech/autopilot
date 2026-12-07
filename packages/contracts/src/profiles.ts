/*
 * Profiles: who a request acts as.
 *
 * A profile is a person (or role) using a runner, with a stable id that never
 * changes when the profile is renamed. Every project, ticket, note, memory,
 * workstream, run, worktree and credential belongs to exactly one profile
 * (`owner_profile_id` on its table). This is not a harness profile: those are
 * the harness accounts a run uses, and their tables already name them
 * `profile_id`.
 *
 * The single-user setup is the default profile. Its id is fixed, so every
 * install that existed before profiles has its data backfilled to the same
 * id and the default profile is always reachable.
 */

/** The id of the profile every existing install's data belongs to. */
export const DEFAULT_PROFILE_ID = "profile_default";

/** The default profile's name until an operator renames it. */
export const DEFAULT_PROFILE_NAME = "Default";
