//! Retained access to an external environment; the native app reads these labels from the approval's scope.

pub const ACCESS_APPROVAL_ACTIONS: &[&str] = &["access_identity", "access_write", "access_followup"];

pub const ACCESS_SETUP_MODES: &[&str] = &["pull_request", "manual", "both"];

pub const ACCESS_WRITE_NEVER_RETAINED: &str = "Future writes each require explicit approval.";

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

/// `credential` is satisfied when the credential is in the vault; `manual` when the user says it is done.
#[crate::contract]
pub enum AccessSetupStepKind {
    Manual,
    Credential,
}

/// A step the user owns.
#[crate::view]
pub struct AccessSetupStep {
    pub id: String,
    /// Who performs it, as a role ("Repository maintainer"), never a name.
    pub owner: String,
    pub text: String,
    pub kind: AccessSetupStepKind,
    pub done: bool,
}

pub fn remaining_setup_steps(steps: &[AccessSetupStep]) -> Vec<&AccessSetupStep> {
    steps.iter().filter(|step| !step.done).collect()
}

/// The exact next step as one sentence, `None` when nothing remains.
pub fn next_setup_step_text(steps: &[AccessSetupStep]) -> Option<String> {
    remaining_setup_steps(steps).first().map(|step| format!("{}: {}", step.owner, step.text))
}

/// Where the person stores the issued credential; the one place the vault key is available.
pub const CREDENTIAL_STORE_HINT: &str = "Open Settings › External access, find this grant and store the agent's credential there";

/// One thing verification looks at, in plain words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupCheck {
    pub label: String,
    pub passed: bool,
    /// What to do when it failed.
    pub fix: String,
}

/// One check per setup step, in order.
pub fn setup_checks(steps: &[AccessSetupStep]) -> Vec<SetupCheck> {
    steps
        .iter()
        .map(|step| match step.kind {
            AccessSetupStepKind::Credential => SetupCheck {
                label: "The agent's credential is stored in the vault".into(),
                passed: step.done,
                fix: format!("{CREDENTIAL_STORE_HINT}, then verify again."),
            },
            AccessSetupStepKind::Manual => SetupCheck {
                label: format!("{}: {}", step.owner, step.text),
                passed: step.done,
                fix: "Do this step, then verify again.".into(),
            },
        })
        .collect()
}

/// A passed check is a tick; a failed one says what to fix. Never includes a secret value.
pub fn setup_report(checks: &[SetupCheck]) -> String {
    checks
        .iter()
        .map(|check| if check.passed { format!("✓ {}", check.label) } else { format!("✗ {} — to fix: {}", check.label, check.fix) })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The GCP project of a service-account identity (`name@project.iam.gserviceaccount.com`).
fn gcp_service_account(identity: &str) -> Option<(&str, &str)> {
    let (name, host) = identity.trim().split_once('@')?;
    let project = host.strip_suffix(".iam.gserviceaccount.com")?;
    (!name.is_empty() && !project.is_empty() && !name.contains(char::is_whitespace) && !project.contains(char::is_whitespace)).then_some((name, project))
}

/// Exact commands the person runs to create a GCP service account and its key; `None` for any other identity.
/// The role bindings come from the proposal's own steps, so none are guessed here.
pub fn gcp_setup_commands(identity: &str) -> Option<String> {
    let (name, project) = gcp_service_account(identity)?;
    let email = identity.trim();
    Some(format!(
        "gcloud iam service-accounts create {name} --project {project}\n\
         gcloud iam service-accounts keys create {name}-key.json --iam-account {email}\n\
         gcloud iam service-accounts describe {email} --project {project}"
    ))
}

/// The fields both access moments show.
pub fn access_grant_fields(id: &str, environment: &str, identity: &str, state: &str) -> String {
    format!("Environment: {environment}\nAgent identity: {identity}\nGrant: {id} · {state}")
}

/// A stable key for an environment name, so a re-proposal finds the same grant.
pub fn access_environment_key(environment: &str) -> String {
    let mut key = String::new();
    let mut gap = false;
    for ch in environment.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if gap && !key.is_empty() {
                key.push('-');
            }
            gap = false;
            key.push(ch);
        } else {
            gap = true;
        }
    }
    crate::js::truncate(&key, 120)
}

/// One grant as the app reads it, never its ciphertext.
#[crate::view]
pub struct AccessGrantView {
    pub id: String,
    pub project_id: String,
    /// Human environment name, e.g. "Acme / storefront / Production".
    pub environment: String,
    /// What the environment is, in the agent's words ("cloud project"). Two environments of one
    /// kind are separate grants.
    pub kind: String,
    /// The agent's own identity in that environment. Never the user's login.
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

/// One write approved through a grant.
#[crate::view]
pub struct AccessInventoryWrite {
    pub operation: String,
    pub target: String,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
}

/// One row of Settings › External access.
#[crate::view]
pub struct AccessInventoryEntry {
    #[contract(flatten)]
    pub grant: AccessGrantView,
    pub project_name: String,
    /// The read scope as the agent described it in its identity proposal; falls back to the
    /// environment kind.
    pub read_scope: String,
    /// The conversation that asked, as its title.
    pub source: Option<String>,
    /// The identity approval waiting on the user, when the grant is awaiting one.
    pub pending_approval_id: Option<String>,
    pub writes: Vec<AccessInventoryWrite>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_steps_and_fields_read_as_the_typescript_helpers() {
        assert_eq!(access_environment_key("  Acme / Storefront / Production! "), "acme-storefront-production");
        assert_eq!(access_environment_key("--"), "");
        assert_eq!(access_environment_key("Ünïcode db"), "n-code-db");
        let step = |id: &str, done| AccessSetupStep { id: id.into(), owner: "You".into(), text: id.into(), kind: AccessSetupStepKind::Manual, done };
        assert_eq!(next_setup_step_text(&[step("a", true), step("b", false)]).as_deref(), Some("You: b"));
        assert_eq!(next_setup_step_text(&[step("a", true)]), None);
        let steps = [step("a", true), AccessSetupStep { kind: AccessSetupStepKind::Credential, ..step("credential", false) }];
        let report = setup_report(&setup_checks(&steps));
        assert!(report.starts_with("✓ You: a\n✗ The agent's credential is stored in the vault — to fix: Open Settings › External access"), "{report}");
        let sa = "autopilot-sops@smikkel-development.iam.gserviceaccount.com";
        let commands = gcp_setup_commands(sa).unwrap();
        assert!(commands.contains("gcloud iam service-accounts create autopilot-sops --project smikkel-development"));
        assert!(commands.contains(&format!("--iam-account {sa}")));
        assert_eq!(gcp_setup_commands("autopilot-reader"), None);
        assert_eq!(gcp_setup_commands("a b@p.iam.gserviceaccount.com"), None);
        assert_eq!(access_grant_fields("gnt_1", "Prod", "bot", "Ready"), "Environment: Prod\nAgent identity: bot\nGrant: gnt_1 · Ready");
    }
}
