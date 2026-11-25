//! Harness credentials in the native app.
//!
//! The scheme (sealed vault-key wraps, credential AEAD, recovery) and the wire
//! shapes are `autopilot_contracts::harness_credentials`, shared with the API
//! and the worker; this module re-exports them and adds the app's own parts:
//! the credential spec read from a served harness, and preparing a rotation.

use zeroize::Zeroize;

pub use autopilot_contracts::computers::{ComputerRole, ComputerView, InstallableHarness};
pub use autopilot_contracts::harness_credentials::*;
pub use autopilot_contracts::project_vault::VaultRotationProjectFile;
use autopilot_contracts::project_vault::{project_vault_aad, ProjectVaultFileRef};
pub use autopilot_contracts::vault_settings::{
    CredentialProfileRef, HarnessCredentialView, RotatedCredential, VaultAuditEntry,
    VaultAuditSubjectKind, VaultDeviceView, VaultRotationBrokerAccount, VaultRotationCredential,
    VaultRotationRecipientRef, VaultRotationView, VaultSettingsView,
};

/* ------------------------------------------------------------------ */
/* Credential catalogue                                                */
/* ------------------------------------------------------------------ */

/// One headless credential kind, as the harness declares it (its first vault
/// credential method). Built from the definition the API serves, never from a
/// table in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSpec {
    pub harness_id: String,
    pub kind: String,
    pub label: String,
    pub env_var: String,
    pub placeholder: String,
    pub help: String,
    pub max_length: usize,
    /// How the value can be produced automatically, when the harness declares it.
    pub sign_in: Option<crate::harness::definition::SignInSpec>,
}

impl CredentialSpec {
    /// The harness's vault credential, if its definition declares one.
    pub fn for_harness(harness: &crate::api::Harness) -> Option<Self> {
        let definition = harness.definition.as_ref()?;
        let method = definition.vault_method()?;
        Some(Self {
            harness_id: harness.id.clone(),
            kind: method.kind.clone()?,
            label: method
                .field_label
                .clone()
                .unwrap_or_else(|| method.label.clone()),
            env_var: method.env_var.clone()?,
            placeholder: method.placeholder.clone().unwrap_or_default(),
            help: method
                .help
                .clone()
                .unwrap_or_else(|| method.description.clone()),
            max_length: method.max_length.unwrap_or(4096),
            sign_in: method.sign_in.clone(),
        })
    }
}

/* ------------------------------------------------------------------ */
/* Settings input                                                      */
/* ------------------------------------------------------------------ */

/// The limits offered for how many agents a computer runs at once.
pub const AGENT_LIMITS: [i64; 10] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32];

/// The choices for one computer's limit: "follow the default" first, then
/// [`AGENT_LIMITS`], plus the current setting when it is not one of them.
/// Returns the labels, the value each stands for, and the one selected.
pub fn agent_limit_choices(
    setting: Option<i64>,
    effective: i64,
) -> (Vec<String>, Vec<Option<i64>>, usize) {
    let mut values: Vec<Option<i64>> = vec![None];
    values.extend(AGENT_LIMITS.iter().copied().map(Some));
    if let Some(custom) = setting.filter(|value| !AGENT_LIMITS.contains(value)) {
        values.push(Some(custom));
        values[1..].sort();
    }
    let labels = values
        .iter()
        .map(|value| match value {
            // Without a setting the effective limit is the default in force.
            None if setting.is_none() && effective > 0 => format!("Default ({effective})"),
            None => "Default".to_owned(),
            Some(limit) => limit.to_string(),
        })
        .collect();
    let selected = values
        .iter()
        .position(|value| *value == setting)
        .unwrap_or(0);
    (labels, values, selected)
}

/// A pasted token or key as it should be stored. Copying one a terminal
/// wrapped over several lines brings its line breaks and indentation along,
/// and a credential stored with them is rejected by the vendor. No token or
/// key contains white space, so all of it is removed.
pub fn pasted_secret(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).collect()
}

/* ------------------------------------------------------------------ */
/* Vault-key rotation                                                  */
/* ------------------------------------------------------------------ */

/// One ciphertext to re-encrypt, with its stable row id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialToRotate {
    pub id: String,
    pub ciphertext: CredentialCiphertext,
    /// What the ciphertext is bound to: [`CREDENTIAL_AAD`] for a credential or
    /// a broker account, `project_vault_aad` for a project vault file.
    pub aad: String,
}

impl CredentialToRotate {
    pub fn credential(id: &str, ciphertext: &CredentialCiphertext) -> Self {
        Self {
            id: id.to_owned(),
            ciphertext: ciphertext.clone(),
            aad: CREDENTIAL_AAD.to_owned(),
        }
    }

    pub fn project_file(file: &VaultRotationProjectFile) -> Self {
        Self {
            id: file.id.clone(),
            ciphertext: file.ciphertext.clone(),
            aad: project_vault_aad(ProjectVaultFileRef {
                project_id: &file.project_id,
                repo_id: &file.repo_id,
                path: &file.path,
            }),
        }
    }
}

/// Open each ciphertext under the old key and seal it again under the new
/// one, bound to the same AAD.
fn reencrypt(
    old_vault_key: &str,
    new_vault_key: &str,
    rows: &[CredentialToRotate],
) -> Result<Vec<RotatedCredential>, String> {
    rows.iter()
        .map(|row| {
            let mut plaintext =
                decrypt_credential_with_aad(old_vault_key, &row.ciphertext, &row.aad)?;
            let ciphertext =
                encrypt_harness_credential_with_aad(new_vault_key, &plaintext, None, &row.aad);
            plaintext.zeroize();
            Ok(RotatedCredential {
                id: row.id.clone(),
                ciphertext: ciphertext?,
            })
        })
        .collect()
}

/// One device that should receive the new vault key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotationRecipient {
    pub kind: VaultRecipientKind,
    pub id: String,
    pub fingerprint: Option<String>,
    pub public_key: String,
}

/// The result of a local rotation, ready for the one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRotation {
    /// The new key; the caller persists it only after the command succeeds.
    pub vault_key: String,
    pub recovery_wrap: RecoveryWrap,
    pub recipients: Vec<VaultRecipient>,
    pub credentials: Vec<RotatedCredential>,
    /// Broker refresh tokens, re-encrypted under the same new key.
    pub broker_accounts: Vec<RotatedCredential>,
    /// Project vault files, re-encrypted under the same new key.
    pub project_files: Vec<RotatedCredential>,
    /// Environment access credentials, re-encrypted under the same new key.
    pub access_grants: Vec<RotatedCredential>,
}

/// Re-encrypt every credential under a fresh vault key and re-wrap it for every
/// remaining approved device. No plaintext or key leaves this function.
pub fn prepare_vault_rotation(
    old_vault_key: &str,
    recovery_key: &str,
    credentials: &[CredentialToRotate],
    broker_accounts: &[CredentialToRotate],
    project_files: &[CredentialToRotate],
    access_grants: &[CredentialToRotate],
    recipients: &[RotationRecipient],
) -> Result<PreparedRotation, String> {
    let new_vault_key = create_vault_key()?;
    let recovery_wrap = wrap_vault_key_for_recovery(&new_vault_key, recovery_key, None, None)?;
    let mut sealed = Vec::with_capacity(recipients.len());
    for recipient in recipients {
        let envelope = seal_vault_key_for_recipient(&new_vault_key, &recipient.public_key, None)?;
        sealed.push(VaultRecipient {
            kind: recipient.kind,
            id: recipient.id.clone(),
            fingerprint: recipient.fingerprint.clone(),
            envelope,
        });
    }
    let rotated = reencrypt(old_vault_key, &new_vault_key, credentials)?;
    let rotated_broker = reencrypt(old_vault_key, &new_vault_key, broker_accounts)?;
    let rotated_files = reencrypt(old_vault_key, &new_vault_key, project_files)?;
    let rotated_grants = reencrypt(old_vault_key, &new_vault_key, access_grants)?;
    Ok(PreparedRotation {
        vault_key: new_vault_key,
        recovery_wrap,
        recipients: sealed,
        credentials: rotated,
        broker_accounts: rotated_broker,
        project_files: rotated_files,
        access_grants: rotated_grants,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::project_vault::{
        decrypt_project_vault_file, encrypt_project_vault_file,
    };
    use serde::Deserialize;

    /// The parts of the shared credential vectors the app's own tests need.
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Vectors {
        vault_key: String,
        recipient_a: RecipientVector,
        sealed_for_b: SealedBoxEnvelope,
        credential: CredentialVector,
        recovery: RecoveryVector,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecipientVector {
        secret_key: String,
        public_key: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CredentialVector {
        plaintext: String,
        envelope: CredentialCiphertext,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecoveryVector {
        key: String,
    }

    fn vectors() -> Vectors {
        serde_json::from_str(include_str!(
            "../../../../packages/contracts/src/harness-credentials.vectors.json"
        ))
        .expect("the shared credential vectors parse")
    }

    #[test]
    fn a_computers_limit_is_the_default_or_one_of_the_offered_numbers() {
        let (labels, values, selected) = agent_limit_choices(None, 4);
        assert_eq!(labels[0], "Default (4)");
        assert_eq!(values[0], None);
        assert_eq!(selected, 0);
        assert_eq!(values.len(), AGENT_LIMITS.len() + 1);

        let (labels, values, selected) = agent_limit_choices(Some(8), 8);
        assert_eq!(labels[0], "Default");
        assert_eq!(values[selected], Some(8));

        // A limit set some other way is still shown, in order.
        let (labels, values, selected) = agent_limit_choices(Some(5), 5);
        assert_eq!(values[selected], Some(5));
        assert_eq!(labels[selected], "5");
        assert_eq!(values[selected - 1], Some(4));
        assert_eq!(values[selected + 1], Some(6));
    }

    #[test]
    fn a_pasted_token_loses_the_line_breaks_a_terminal_added() {
        assert_eq!(
            pasted_secret("  sk-ant-oat01-AbC\n  dEf_123\r\n  xyz \n"),
            "sk-ant-oat01-AbCdEf_123xyz"
        );
        assert_eq!(pasted_secret("sk-live-1"), "sk-live-1");
        assert_eq!(pasted_secret(" \n"), "");
    }

    #[test]
    fn a_credential_spec_comes_from_the_served_definition_for_any_harness() {
        // A harness the app has never heard of: its declaration is enough.
        let harness: crate::api::Harness = serde_json::from_value(serde_json::json!({
            "id": "acme",
            "name": "Acme Agent",
            "definition": {
                "id": "acme",
                "name": "Acme Agent",
                "credentials": [
                    {"id": "acme-sub", "label": "Acme plan", "billing": "subscription", "storage": "broker"},
                    {"id": "acme-key", "label": "Acme key", "billing": "credits", "storage": "vault",
                     "kind": "acme_api_key", "envVar": "ACME_API_KEY", "fieldLabel": "Acme API key", "maxLength": 128}
                ]
            }
        }))
        .unwrap();
        let spec =
            CredentialSpec::for_harness(&harness).expect("the vault method becomes the spec");
        assert_eq!(spec.kind, "acme_api_key");
        assert_eq!(spec.env_var, "ACME_API_KEY");
        assert_eq!(spec.label, "Acme API key");
        assert_eq!(spec.max_length, 128);
        let bare: crate::api::Harness =
            serde_json::from_value(serde_json::json!({"id": "plain", "name": "Plain"})).unwrap();
        assert_eq!(
            CredentialSpec::for_harness(&bare),
            None,
            "no definition, no credential"
        );
    }

    #[test]
    fn vault_rotation_re_encrypts_every_credential_and_rewraps_the_remaining_devices() {
        let v = vectors();
        let file = ProjectVaultFileRef {
            project_id: "proj_1",
            repo_id: "repo_1",
            path: ".env",
        };
        let stored = VaultRotationProjectFile {
            id: "pvf_1".into(),
            project_id: file.project_id.into(),
            repo_id: file.repo_id.into(),
            path: file.path.into(),
            ciphertext: encrypt_project_vault_file(&v.vault_key, b"API_KEY=abcdefgh\n", file)
                .unwrap(),
        };
        let prepared = prepare_vault_rotation(
            &v.vault_key,
            &v.recovery.key,
            &[CredentialToRotate::credential(
                "cred_1",
                &v.credential.envelope,
            )],
            &[CredentialToRotate::credential(
                "br_1",
                &v.credential.envelope,
            )],
            &[CredentialToRotate::project_file(&stored)],
            &[CredentialToRotate::credential(
                "gnt_1",
                &v.credential.envelope,
            )],
            &[RotationRecipient {
                kind: VaultRecipientKind::Runtime,
                id: "rt_a".into(),
                fingerprint: Some("rtfp-1111-2222-3333-4444-5555".into()),
                public_key: v.recipient_a.public_key.clone(),
            }],
        )
        .expect("rotation prepares");

        assert_ne!(prepared.vault_key, v.vault_key);
        assert_eq!(prepared.credentials.len(), 1);
        assert_eq!(prepared.broker_accounts.len(), 1);
        assert_eq!(prepared.access_grants.len(), 1);
        assert_eq!(prepared.access_grants.len(), 1);
        assert_eq!(prepared.recipients.len(), 1);

        // The remaining device opens the new key and reads the new ciphertext.
        let opened =
            open_sealed_vault_key(&prepared.recipients[0].envelope, &v.recipient_a.secret_key)
                .expect("the new key opens on the remaining device");
        assert_eq!(opened, prepared.vault_key);
        assert_eq!(
            decrypt_harness_credential(&opened, &prepared.credentials[0].ciphertext).unwrap(),
            v.credential.plaintext
        );
        assert_eq!(
            decrypt_harness_credential(&opened, &prepared.broker_accounts[0].ciphertext).unwrap(),
            v.credential.plaintext
        );
        assert_eq!(
            decrypt_harness_credential(&opened, &prepared.access_grants[0].ciphertext).unwrap(),
            v.credential.plaintext
        );

        // A vault file keeps its binding: it opens under the new key for its
        // own path only, and the ciphertext the old key made no longer opens.
        let rotated_file = &prepared.project_files[0];
        assert_eq!(rotated_file.id, "pvf_1");
        assert_eq!(
            decrypt_project_vault_file(&opened, &rotated_file.ciphertext, file).unwrap(),
            b"API_KEY=abcdefgh\n"
        );
        let moved = ProjectVaultFileRef {
            path: ".env.local",
            ..file
        };
        assert!(decrypt_project_vault_file(&opened, &rotated_file.ciphertext, moved).is_err());
        assert!(decrypt_project_vault_file(&v.vault_key, &rotated_file.ciphertext, file).is_err());
        assert!(decrypt_project_vault_file(&opened, &stored.ciphertext, file).is_err());

        // The old key cannot read the rotated value, and the recovery key still
        // restores the new vault key.
        assert!(
            decrypt_harness_credential(&v.vault_key, &prepared.credentials[0].ciphertext).is_err()
        );
        assert_eq!(
            restore_vault_key(&prepared.recovery_wrap, &v.recovery.key).unwrap(),
            prepared.vault_key
        );
    }

    #[test]
    fn a_rotation_that_cannot_open_one_credential_changes_nothing() {
        let v = vectors();
        let mut broken = v.credential.envelope.clone();
        broken.ciphertext = v.sealed_for_b.ciphertext.clone();
        let error = prepare_vault_rotation(
            &v.vault_key,
            &v.recovery.key,
            &[CredentialToRotate::credential("cred_1", &broken)],
            &[],
            &[],
            &[],
            &[],
        );
        assert!(error.is_err());
    }
}
