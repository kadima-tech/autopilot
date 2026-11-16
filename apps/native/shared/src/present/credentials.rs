//! The Runtimes screen's credential and vault state.
//!
//! Pure so the screen only renders: which profiles can hold a headless
//! credential, whether one is attached, and whether the vault key is wrapped
//! for each approved runtime.

use crate::api::{Harness, HarnessProfile, Runtime};
use crate::harness_credentials::{CredentialSpec, VaultView};
use crate::runtime_identity::RuntimeApprovalState;

/// One profile that accepts a headless credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialProfile {
    pub harness_id: String,
    pub harness_name: String,
    pub profile_id: String,
    pub profile_name: String,
    pub spec: CredentialSpec,
    /// `None` until a ciphertext is attached.
    pub attached_kind: Option<String>,
    pub attached_env: Option<String>,
    /// The fleet readiness the control plane computed for this profile.
    pub credential_status: Option<String>,
    pub credential_detail: Option<String>,
}

/// Every profile of a harness that has a headless credential kind.
///
/// Ordered by the contract's catalogue, then profile name, so the screen does
/// not reorder itself when the server returns harnesses in another order.
pub fn credential_profiles(harnesses: &[Harness]) -> Vec<CredentialProfile> {
    let mut out: Vec<CredentialProfile> = Vec::new();
    for harness in harnesses {
        let Some(spec) = CredentialSpec::for_harness(harness) else {
            continue;
        };
        for profile in &harness.profiles {
            out.push(profile_row(harness, profile, spec.clone()));
        }
    }
    out.sort_by(|left, right| {
        left.harness_name
            .cmp(&right.harness_name)
            .then_with(|| left.profile_name.cmp(&right.profile_name))
    });
    out
}

fn profile_row(
    harness: &Harness,
    profile: &HarnessProfile,
    spec: CredentialSpec,
) -> CredentialProfile {
    let attached = profile
        .credentials
        .iter()
        .find(|credential| credential.kind == spec.kind);
    CredentialProfile {
        harness_id: harness.id.clone(),
        harness_name: if harness.name.is_empty() {
            harness.id.clone()
        } else {
            harness.name.clone()
        },
        profile_id: profile.id.clone(),
        profile_name: if profile.name.is_empty() {
            profile.id.clone()
        } else {
            profile.name.clone()
        },
        spec,
        attached_kind: attached.map(|credential| credential.kind.clone()),
        attached_env: attached.map(|credential| credential.env_var.clone()),
        credential_status: profile.credential_status.clone(),
        credential_detail: profile.credential_detail.clone(),
    }
}

impl CredentialProfile {
    /// Whether a headless credential is already attached.
    pub fn attached(&self) -> bool {
        self.attached_kind.is_some()
    }

    /// The status tag: ready, stored-but-unchecked, unreadable, or missing.
    ///
    /// A profile is ready on a runtime when the CLI is installed there and this
    /// credential decrypts; a local login is not required.
    pub fn status(&self) -> String {
        let Some(env) = self.attached_env.as_deref() else {
            return "No credential".to_owned();
        };
        match self.credential_status.as_deref() {
            Some("ready") => format!("Ready · {env}"),
            Some("unreadable") => "Cannot decrypt · rewrap vault".to_owned(),
            Some("unavailable") => format!("Stored · waiting for a runtime · {env}"),
            _ => format!("Stored · {env}"),
        }
    }

    /// Whether an approved runtime has proved it can decrypt this credential.
    pub fn ready(&self) -> bool {
        self.credential_status.as_deref() == Some("ready")
    }

    /// Whether the last fleet check failed for a reason the user can fix.
    pub fn unreadable(&self) -> bool {
        self.credential_status.as_deref() == Some("unreadable")
    }

    /// `Claude Code · work`, for the form's title.
    pub fn title(&self) -> String {
        format!("{} · {}", self.harness_name, self.profile_name)
    }
}

/// Whether the native app has a vault key for this install.
pub fn vault_ready(vault: Option<&VaultView>) -> bool {
    vault.is_some()
}

/// Where one runtime stands relative to the vault's wrapped copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeVaultState {
    /// Not approved, so it must not receive a copy.
    NotApproved,
    /// Approved, but it has not presented a key yet.
    NoKey,
    /// Approved with a key, but the vault has no matching wrap.
    Missing,
    /// Approved and the vault is wrapped to this exact key.
    Wrapped,
}

impl RuntimeVaultState {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotApproved => "Vault key not wrapped",
            Self::NoKey => "No runtime key yet",
            Self::Missing => "Vault key not wrapped",
            Self::Wrapped => "Vault key wrapped",
        }
    }

    pub fn wrapped(self) -> bool {
        self == Self::Wrapped
    }
}

/// The approval-with-vault state shown on a runtime card.
pub fn runtime_vault_state(runtime: &Runtime, vault: Option<&VaultView>) -> RuntimeVaultState {
    if runtime.approval() != RuntimeApprovalState::Approved {
        return RuntimeVaultState::NotApproved;
    }
    let Some(public_key) = runtime.public_key.as_deref().filter(|key| !key.is_empty()) else {
        return RuntimeVaultState::NoKey;
    };
    let Some(vault) = vault else {
        return RuntimeVaultState::Missing;
    };
    let wrapped = vault.recipients.iter().any(|recipient| {
        recipient.kind == crate::harness_credentials::VaultRecipientKind::Runtime
            && recipient.id == runtime.id
            && recipient
                .fingerprint
                .as_deref()
                .zip(runtime.fingerprint.as_deref())
                .is_some_and(|(left, right)| left == right)
    });
    // A changed key would carry the old approval's wrap, so require the
    // fingerprint, not just the id.
    if wrapped && !public_key.is_empty() {
        RuntimeVaultState::Wrapped
    } else {
        RuntimeVaultState::Missing
    }
}

/// `N approved runtime(s) can decrypt` for the vault panel.
pub fn wrapped_runtime_count(runtimes: &[Runtime], vault: Option<&VaultView>) -> usize {
    runtimes
        .iter()
        .filter(|runtime| runtime_vault_state(runtime, vault).wrapped())
        .count()
}

/// `one wrapped copy for each approved runtime` and the count.
pub fn vault_summary(runtimes: &[Runtime], vault: Option<&VaultView>) -> String {
    match vault {
        None => "No vault key yet. Add a credential to create one.".to_owned(),
        Some(vault) => {
            let approved = runtimes
                .iter()
                .filter(|runtime| runtime.approval() == RuntimeApprovalState::Approved)
                .count();
            let wrapped = wrapped_runtime_count(runtimes, Some(vault));
            format!(
                "Vault key wrapped for {wrapped} of {approved} approved runtime{}",
                crate::present::plural(approved)
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness_credentials::{VaultRecipientSummary, VaultView};

    fn profile(
        id: &str,
        name: &str,
        credentials: Vec<crate::harness_credentials::HarnessCredentialSummary>,
    ) -> HarnessProfile {
        HarnessProfile {
            id: id.into(),
            name: name.into(),
            file_count: 2,
            credentials,
            ..Default::default()
        }
    }

    /// A harness as the API serves it: its definition declares the vault
    /// credential (here, the real kinds for the harnesses these tests name).
    fn harness(id: &str, name: &str, profiles: Vec<HarnessProfile>) -> Harness {
        let vault = match id {
            "claude" => Some(("claude_code_oauth_token", "CLAUDE_CODE_OAUTH_TOKEN")),
            "codex" => Some(("openai_api_key", "OPENAI_API_KEY")),
            _ => None,
        };
        let definition = serde_json::json!({
            "id": id,
            "name": name,
            "credentials": vault.map(|(kind, env)| vec![serde_json::json!({
                "id": format!("{id}-key"), "label": "Key", "billing": "credits", "storage": "vault",
                "kind": kind, "envVar": env,
            })]).unwrap_or_default(),
        });
        Harness {
            id: id.into(),
            name: name.into(),
            profiles,
            definition: Some(serde_json::from_value(definition).unwrap()),
            ..Default::default()
        }
    }

    fn runtime(state: &str, key: Option<&str>, fingerprint: Option<&str>) -> Runtime {
        Runtime {
            id: "rt_1".into(),
            approval_state: state.into(),
            public_key: key.map(str::to_owned),
            fingerprint: fingerprint.map(str::to_owned),
            ..Default::default()
        }
    }

    fn vault(recipient_fingerprint: Option<&str>) -> VaultView {
        VaultView {
            id: "vault_install".into(),
            recovery_wrap: crate::harness_credentials::RecoveryWrap {
                v: 1,
                alg: crate::harness_credentials::RECOVERY_AEAD_ALGORITHM.into(),
                salt: "AAAAAAAAAAAAAAAAAAAAAA".into(),
                nonce: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into(),
                ciphertext: "AAAA".into(),
            },
            recipients: vec![VaultRecipientSummary {
                kind: crate::harness_credentials::VaultRecipientKind::Runtime,
                id: "rt_1".into(),
                fingerprint: recipient_fingerprint.map(str::to_owned),
            }],
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
        }
    }

    #[test]
    fn only_approved_runtimes_with_matching_keys_are_wrapped() {
        let key = "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        let fingerprint = "rtfp-E805-33A1-553B-90EF-3A88";
        assert_eq!(
            runtime_vault_state(
                &runtime("approved", Some(key), Some(fingerprint)),
                Some(&vault(Some(fingerprint)))
            ),
            RuntimeVaultState::Wrapped
        );
        assert_eq!(
            runtime_vault_state(
                &runtime("approved", Some(key), Some(fingerprint)),
                Some(&vault(Some("rtfp-0000-0000-0000-0000-0000")))
            ),
            RuntimeVaultState::Missing
        );
        assert_eq!(
            runtime_vault_state(
                &runtime("approved", Some(key), Some(fingerprint)),
                Some(&vault(None))
            ),
            RuntimeVaultState::Missing
        );
        assert_eq!(
            runtime_vault_state(
                &runtime("approved", None, None),
                Some(&vault(Some(fingerprint)))
            ),
            RuntimeVaultState::NoKey
        );
        assert_eq!(
            runtime_vault_state(
                &runtime("pending", Some(key), Some(fingerprint)),
                Some(&vault(Some(fingerprint)))
            ),
            RuntimeVaultState::NotApproved
        );
        assert!(!RuntimeVaultState::NotApproved.wrapped());
        assert_eq!(RuntimeVaultState::Wrapped.label(), "Vault key wrapped");
    }

    #[test]
    fn the_profile_list_is_ordered_and_shows_the_attached_credential() {
        let attached = crate::harness_credentials::HarnessCredentialSummary {
            kind: "claude_code_oauth_token".into(),
            env_var: "CLAUDE_CODE_OAUTH_TOKEN".into(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
        };
        let harnesses = vec![
            harness(
                "codex",
                "Codex CLI",
                vec![profile("prof_c", "work", vec![])],
            ),
            harness(
                "claude",
                "Claude Code",
                vec![
                    profile("prof_b", "work", vec![attached]),
                    profile("prof_a", "home", vec![]),
                ],
            ),
            harness(
                "antigravity",
                "Antigravity",
                vec![profile("prof_d", "default", vec![])],
            ),
        ];
        let rows = credential_profiles(&harnesses);
        assert_eq!(rows.len(), 3);
        let claude: Vec<_> = rows
            .iter()
            .filter(|row| row.harness_id == "claude")
            .collect();
        assert_eq!(claude[0].profile_name, "home");
        assert!(claude[1].attached());
        assert_eq!(claude[1].status(), "Stored · CLAUDE_CODE_OAUTH_TOKEN");
        assert_eq!(claude[1].title(), "Claude Code · work");
        assert!(!claude[0].attached());
        assert_eq!(claude[0].status(), "No credential");
    }

    #[test]
    fn the_vault_summary_counts_only_matching_approved_runtimes() {
        let key = "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        let fingerprint = "rtfp-E805-33A1-553B-90EF-3A88";
        let runtimes = vec![
            runtime("approved", Some(key), Some(fingerprint)),
            runtime("pending", Some(key), Some(fingerprint)),
        ];
        assert_eq!(
            wrapped_runtime_count(&runtimes, Some(&vault(Some(fingerprint)))),
            1
        );
        assert_eq!(
            vault_summary(&runtimes, Some(&vault(Some(fingerprint)))),
            "Vault key wrapped for 1 of 1 approved runtime"
        );
        assert_eq!(
            vault_summary(&runtimes, None),
            "No vault key yet. Add a credential to create one."
        );
        assert!(vault_ready(Some(&vault(Some(fingerprint)))));
        assert!(!vault_ready(None));
    }

    #[test]
    fn a_profile_reports_ready_only_when_a_runtime_decrypted_it() {
        let attached = crate::harness_credentials::HarnessCredentialSummary {
            kind: "claude_code_oauth_token".into(),
            env_var: "CLAUDE_CODE_OAUTH_TOKEN".into(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
        };
        let mut profile = profile("prof_work", "work", vec![attached]);
        profile.credential_status = Some("ready".into());
        profile.credential_detail = Some("A runtime decrypted this credential.".into());
        let harness = harness("claude", "Claude Code", vec![profile]);
        let row = credential_profiles(&[harness]).remove(0);
        assert!(row.attached());
        assert!(row.ready());
        assert_eq!(row.status(), "Ready · CLAUDE_CODE_OAUTH_TOKEN");

        let mut unreadable = profile_row_for("unreadable");
        unreadable.credential_status = Some("unreadable".into());
        assert!(unreadable.unreadable());
        assert_eq!(unreadable.status(), "Cannot decrypt · rewrap vault");
    }

    fn profile_row_for(status: &str) -> CredentialProfile {
        let attached = crate::harness_credentials::HarnessCredentialSummary {
            kind: "claude_code_oauth_token".into(),
            env_var: "CLAUDE_CODE_OAUTH_TOKEN".into(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
        };
        let mut profile = profile("prof_work", "work", vec![attached]);
        profile.credential_status = Some(status.into());
        credential_profiles(&[harness("claude", "Claude Code", vec![profile])]).remove(0)
    }
}
