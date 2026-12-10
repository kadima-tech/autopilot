//! The credential vault's Settings view: metadata only.

use serde_json::{Map, Value};

use crate::computers::ComputerView;
use crate::harness_credentials::{CredentialCiphertext, RecoveryWrap, SealedBoxEnvelope, VaultRecipientKind, VaultView};
use crate::project_vault::VaultRotationProjectFile;
use crate::runtime_identity::RuntimeApprovalState;
use crate::view;

/// Where a client device sits in the approval lifecycle, as a runtime does.
pub type ClientDeviceApprovalState = RuntimeApprovalState;

/// One stored credential, without its value or ciphertext.
#[view(derive(Eq))]
pub struct HarnessCredentialView {
    pub id: String,
    pub kind: String,
    pub env_var: String,
    /// What the form calls it, from `HARNESS_CREDENTIAL_SPECS`.
    pub label: String,
    pub harness_id: String,
    pub harness_name: String,
    pub profiles: Vec<CredentialProfileRef>,
    pub created_at: String,
    pub updated_at: String,
    /// The last lease that carried this credential; null until one does.
    pub last_used_at: Option<String>,
}

#[view(derive(Eq))]
pub struct CredentialProfileRef {
    pub id: String,
    pub name: String,
}

/// One device that may hold a wrapped vault key.
#[view(derive(Eq))]
pub struct VaultDeviceView {
    pub kind: VaultRecipientKind,
    pub id: String,
    pub name: String,
    pub host: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    /// `machine_id_from_raw` of the OS hardware id; groups keys into one computer.
    pub machine_id: Option<String>,
    pub public_key: Option<String>,
    pub fingerprint: Option<String>,
    pub approval_state: ClientDeviceApprovalState,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub removed_at: Option<String>,
    /// The runtime's socket state; a client device is online while it reports.
    pub online: bool,
    pub last_seen: Option<String>,
    pub created_at: String,
    /// Whether the current vault has a wrapped copy for this exact key.
    pub wrapped: bool,
}

#[crate::contract]
pub enum VaultAuditSubjectKind {
    Runtime,
    Device,
    Credential,
    Vault,
    Broker,
    /// An investigation target approved, re-reached or revoked.
    InvestigationTarget,
    /// An investigation permission rule added, re-reached or revoked.
    InvestigationRule,
    /// A project's investigation mode.
    Project,
}

/// One approval, revocation or rotation, with who did it and when.
#[view]
pub struct VaultAuditEntry {
    pub id: String,
    /// `runtime.approve`, `device.revoke`, `vault.rotate`, `broker.mint`, …
    pub action: String,
    pub subject_kind: VaultAuditSubjectKind,
    pub subject_id: String,
    pub subject_label: String,
    pub actor_id: String,
    pub detail: Map<String, Value>,
    pub created_at: String,
}

/// The whole Settings screen, in one read.
#[view]
pub struct VaultSettingsView {
    pub vault: Option<VaultView>,
    #[contract(default)]
    pub credentials: Vec<HarnessCredentialView>,
    #[contract(default)]
    pub devices: Vec<VaultDeviceView>,
    /// `devices` grouped by machine; what the Settings screen lists.
    #[contract(default)]
    pub computers: Vec<ComputerView>,
    #[contract(default)]
    pub audit: Vec<VaultAuditEntry>,
}

/// A credential the native app may re-encrypt during vault-key rotation.
#[view(derive(Eq))]
pub struct VaultRotationCredential {
    pub id: String,
    pub profile_id: String,
    pub profile_name: String,
    pub harness_id: String,
    pub harness_name: String,
    pub kind: String,
    pub ciphertext: CredentialCiphertext,
}

/// A broker refresh-token ciphertext the same rotation must re-encrypt.
#[view(derive(Eq))]
pub struct VaultRotationBrokerAccount {
    pub id: String,
    pub harness_id: String,
    pub display_name: String,
    pub ciphertext: CredentialCiphertext,
}

/// An environment access credential the same rotation must re-encrypt.
#[view(derive(Eq))]
pub struct VaultRotationAccessGrant {
    pub id: String,
    pub ciphertext: CredentialCiphertext,
}

#[view(derive(Eq))]
pub struct VaultRotationRecipientRef {
    pub kind: VaultRecipientKind,
    pub id: String,
    pub fingerprint: Option<String>,
}

/// The rotation read: ciphertext only.
#[view(derive(Eq))]
pub struct VaultRotationView {
    #[contract(default)]
    pub credentials: Vec<VaultRotationCredential>,
    /// Broker refresh-token ciphertexts under the same vault key. They must be re-encrypted in the
    /// same rotation or the broker loses the lineage.
    #[contract(default)]
    pub broker_accounts: Vec<VaultRotationBrokerAccount>,
    /// Project vault files, each re-encrypted under its own AAD.
    #[contract(default)]
    pub project_files: Vec<VaultRotationProjectFile>,
    /// Environment access credentials under the same vault key; re-encrypted in the same rotation.
    #[contract(default)]
    pub access_grants: Vec<VaultRotationAccessGrant>,
    #[contract(default)]
    pub recipients: Vec<VaultRotationRecipientRef>,
}

/// One credential's replacement ciphertext, keyed by its stable row id.
#[crate::contract(derive(Eq))]
pub struct RotatedCredential {
    #[contract(id)]
    pub id: String,
    pub ciphertext: CredentialCiphertext,
}

#[view(derive(Eq))]
pub struct VaultRotationRecipient {
    pub kind: VaultRecipientKind,
    pub id: String,
    pub fingerprint: Option<String>,
    pub envelope: SealedBoxEnvelope,
}

/// Rotate the vault key in one atomic write: envelopes only.
#[view(derive(Eq))]
pub struct VaultRotationInput {
    pub recovery_wrap: RecoveryWrap,
    pub recipients: Vec<VaultRotationRecipient>,
    pub credentials: Vec<RotatedCredential>,
    #[contract(optional)]
    pub broker_accounts: Option<Vec<RotatedCredential>>,
    #[contract(optional)]
    pub access_grants: Option<Vec<RotatedCredential>>,
    pub project_files: Option<Vec<RotatedCredential>>,
}
