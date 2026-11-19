//! Retained access to an external environment: the constants of
//! `packages/contracts/src/access-grants.ts`. The control plane owns the
//! behaviour; the native app reads the labels from the approval's scope.

pub const ACCESS_APPROVAL_ACTIONS: &[&str] = &["access_identity", "access_write", "access_followup"];

pub const ACCESS_SETUP_MODES: &[&str] = &["pull_request", "manual", "both"];

pub const ACCESS_WRITE_NEVER_RETAINED: &str = "Future writes each require explicit approval.";

/// Grant state to its label, keyed like the TypeScript table.
pub fn access_grant_state_labels() -> std::collections::BTreeMap<&'static str, &'static str> {
    [
        ("awaiting_identity", "Awaiting identity approval"),
        ("setup_pending", "Identity approved · Setup pending"),
        ("ready", "Read access retained"),
        ("declined", "Identity declined"),
        ("revoked", "Revoked"),
    ]
    .into_iter()
    .collect()
}
