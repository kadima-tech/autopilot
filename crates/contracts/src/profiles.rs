//! Profiles: who a request acts as. Every owned row names one in `owner_profile_id`;
//! not a harness profile, which is a harness account (`profile_id`).

/// The id of the profile every existing install's data belongs to.
pub const DEFAULT_PROFILE_ID: &str = "profile_default";

/// The default profile's name until an operator renames it.
pub const DEFAULT_PROFILE_NAME: &str = "Default";

/// Names the profile a request acts as; absent means the default profile, unknown or disabled is refused.
pub const PROFILE_HEADER: &str = "x-autopilot-profile";
