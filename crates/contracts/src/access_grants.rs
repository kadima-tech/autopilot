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

/// A step the user owns; `credential` is satisfied when the credential is in the vault (`AccessSetupStep`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AccessSetupStep {
    pub id: String,
    pub owner: String,
    pub text: String,
    /// `manual` or `credential`.
    pub kind: &'static str,
    pub done: bool,
}

/// The steps not done yet (`remainingSetupSteps`).
pub fn remaining_setup_steps(steps: &[AccessSetupStep]) -> Vec<&AccessSetupStep> {
    steps.iter().filter(|step| !step.done).collect()
}

/// One grant as the app reads it, never its ciphertext (`AccessGrantView`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessGrantView {
    pub id: String,
    pub project_id: String,
    pub environment: String,
    pub kind: String,
    pub identity: String,
    pub state: String,
    pub state_label: String,
    pub setup_mode: String,
    pub setup: Vec<AccessSetupStep>,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    pub created_at: String,
}

/// One write approved through a grant (`AccessInventoryWrite`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessInventoryWrite {
    pub operation: String,
    pub target: String,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
}

/// One row of Settings › External access (`AccessInventoryEntry`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessInventoryEntry {
    #[serde(flatten)]
    pub grant: AccessGrantView,
    pub project_name: String,
    pub read_scope: String,
    pub source: Option<String>,
    pub pending_approval_id: Option<String>,
    pub writes: Vec<AccessInventoryWrite>,
}
