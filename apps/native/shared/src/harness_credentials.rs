//! Harness credentials: the Rust port of
//! `packages/contracts/src/harness-credentials.ts`.
//!
//! The scheme is defined once in `packages/contracts`; this module is its only
//! native implementation. It creates no second construction:
//!
//! - vault key -> approved runtime: libsodium sealed box (`crypto_box`), with
//!   the nonce derived as BLAKE2b-24(ephemeral pk || recipient pk);
//! - credential: XChaCha20-Poly1305 IETF under the vault key;
//! - recovery: HKDF-SHA256(recovery key) -> XChaCha20-Poly1305 over the vault
//!   key.
//!
//! `harness-credentials.vectors.json` is consumed from the contract package, so
//! the TS and Rust implementations are tested against the same bytes.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use blake2::digest::consts::U24;
use blake2::{Blake2b, Digest};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use crypto_box::{Nonce, PublicKey, SalsaBox, SecretKey};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroize;

use crate::runtime_identity::normalize_runtime_public_key;

pub const VAULT_KEY_BYTES: usize = 32;
pub const RECOVERY_KEY_BYTES: usize = 32;
pub const RECOVERY_KEY_PREFIX: &str = "VRK";
pub const RECOVERY_KEY_HEX_GROUP: usize = 8;
pub const RECOVERY_SALT_BYTES: usize = 16;
pub const AEAD_NONCE_BYTES: usize = 24;

pub const SEALED_BOX_ALGORITHM: &str = "x25519-xsalsa20-poly1305-sealedbox";
pub const CREDENTIAL_AEAD_ALGORITHM: &str = "xchacha20poly1305-ietf";
pub const RECOVERY_AEAD_ALGORITHM: &str = "hkdf-sha256+xchacha20poly1305-ietf";
pub const CREDENTIAL_AAD: &str = "autopilot.harness-credential.v1";
pub const RECOVERY_AAD: &str = "autopilot.vault.recovery.v1";
pub const RECOVERY_INFO: &str = "autopilot.vault.recovery.v1";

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
            label: method.field_label.clone().unwrap_or_else(|| method.label.clone()),
            env_var: method.env_var.clone()?,
            placeholder: method.placeholder.clone().unwrap_or_default(),
            help: method.help.clone().unwrap_or_else(|| method.description.clone()),
            max_length: method.max_length.unwrap_or(4096),
            sign_in: method.sign_in.clone(),
        })
    }
}

/* ------------------------------------------------------------------ */
/* Refresh-token refusal                                               */
/* ------------------------------------------------------------------ */

pub const REFRESH_TOKEN_REFUSAL: &str = "Claude keychain logins and Codex auth.json hold refresh tokens that a headless run cannot renew. Enter CLAUDE_CODE_OAUTH_TOKEN or an API key instead.";

/// Whether a pasted value is the JSON shape Claude Code or Codex stores.
pub fn looks_like_refresh_token_login(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("\"claudeaioauth\"")
        || lower.contains("\"refresh_token\"")
        || lower.contains("\"refreshtoken\"")
        || lower.contains("\"access_token\"")
        || lower.contains("\"accesstoken\"")
    {
        return true;
    }
    if !text.starts_with('{') {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(text)
        .map(|value| refresh_login_object(&value))
        .unwrap_or_else(|_| lower.contains("claudeaioauth"))
}

fn refresh_login_object(value: &serde_json::Value) -> bool {
    let Some(record) = value.as_object() else {
        return false;
    };
    record.contains_key("claudeAiOauth")
        || record.contains_key("refresh_token")
        || record.contains_key("refreshToken")
        || record
            .get("tokens")
            .is_some_and(|tokens| tokens.is_object())
        || record.contains_key("access_token")
        || record.contains_key("accessToken")
}

/// The limits offered for how many agents a computer runs at once.
pub const AGENT_LIMITS: [i64; 10] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32];

/// The choices for one computer's limit: "follow the default" first, then
/// [`AGENT_LIMITS`], plus the current setting when it is not one of them.
/// Returns the labels, the value each stands for, and the one selected.
pub fn agent_limit_choices(setting: Option<i64>, effective: i64) -> (Vec<String>, Vec<Option<i64>>, usize) {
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
    let selected = values.iter().position(|value| *value == setting).unwrap_or(0);
    (labels, values, selected)
}

/// A pasted token or key as it should be stored. Copying one a terminal
/// wrapped over several lines brings its line breaks and indentation along,
/// and a credential stored with them is rejected by the vendor. No token or
/// key contains white space, so all of it is removed.
pub fn pasted_secret(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).collect()
}

pub fn refresh_token_refusal(value: &str) -> Option<&'static str> {
    looks_like_refresh_token_login(value).then_some(REFRESH_TOKEN_REFUSAL)
}

/* ------------------------------------------------------------------ */
/* Wire envelopes                                                      */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealedBoxEnvelope {
    pub v: u8,
    pub alg: String,
    pub ephemeral_public_key: String,
    pub ciphertext: String,
}

impl SealedBoxEnvelope {
    pub fn valid(&self) -> bool {
        self.v == 1
            && self.alg == SEALED_BOX_ALGORITHM
            && normalize_runtime_public_key(&self.ephemeral_public_key).is_some()
            && decode_any(&self.ciphertext).is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialCiphertext {
    pub v: u8,
    pub alg: String,
    pub nonce: String,
    pub ciphertext: String,
}

impl CredentialCiphertext {
    pub fn valid(&self) -> bool {
        self.v == 1
            && self.alg == CREDENTIAL_AEAD_ALGORITHM
            && decode_exact(&self.nonce, AEAD_NONCE_BYTES).is_some()
            && decode_any(&self.ciphertext).is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryWrap {
    pub v: u8,
    pub alg: String,
    pub salt: String,
    pub nonce: String,
    pub ciphertext: String,
}

impl RecoveryWrap {
    pub fn valid(&self) -> bool {
        self.v == 1
            && self.alg == RECOVERY_AEAD_ALGORITHM
            && decode_exact(&self.salt, RECOVERY_SALT_BYTES).is_some()
            && decode_exact(&self.nonce, AEAD_NONCE_BYTES).is_some()
            && decode_any(&self.ciphertext).is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultRecipient {
    pub kind: String,
    pub id: String,
    pub fingerprint: Option<String>,
    pub envelope: SealedBoxEnvelope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultView {
    pub id: String,
    pub recovery_wrap: RecoveryWrap,
    pub recipients: Vec<VaultRecipientSummary>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultRecipientSummary {
    pub kind: String,
    pub id: String,
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessCredentialSummary {
    pub kind: String,
    pub env_var: String,
    pub created_at: String,
}

/* ------------------------------------------------------------------ */
/* Settings: the vault's credential, device and audit views            */
/* ------------------------------------------------------------------ */

/// One stored credential as Settings lists it. Never the value or ciphertext.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessCredentialView {
    pub id: String,
    pub kind: String,
    pub env_var: String,
    pub label: String,
    pub harness_id: String,
    pub harness_name: String,
    pub profiles: Vec<CredentialProfileRef>,
    pub created_at: String,
    pub updated_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialProfileRef {
    pub id: String,
    pub name: String,
}

/// One runtime or trusted client device that may hold a wrapped vault key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultDeviceView {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub host: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    /// Groups this key with the other keys on the same computer.
    #[serde(default)]
    pub machine_id: Option<String>,
    pub public_key: Option<String>,
    pub fingerprint: Option<String>,
    pub approval_state: String,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub removed_at: Option<String>,
    pub online: bool,
    pub last_seen: Option<String>,
    pub created_at: String,
    pub wrapped: bool,
}

/// One approval, revocation or rotation in the Settings ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultAuditEntry {
    pub id: String,
    pub action: String,
    pub subject_kind: String,
    pub subject_id: String,
    pub subject_label: String,
    pub actor_id: String,
    pub detail: serde_json::Value,
    pub created_at: String,
}

/// The whole Settings read: metadata only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultSettingsView {
    pub vault: Option<VaultView>,
    #[serde(default)]
    pub credentials: Vec<HarnessCredentialView>,
    #[serde(default)]
    pub devices: Vec<VaultDeviceView>,
    /// `devices` grouped by machine (`groupComputers` in the contracts).
    #[serde(default)]
    pub computers: Vec<ComputerView>,
    #[serde(default)]
    pub audit: Vec<VaultAuditEntry>,
}

/// One computer: the app's key and any worker keys on the same machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerView {
    pub id: String,
    pub name: String,
    pub host: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    /// `worker` and/or `app`.
    #[serde(default)]
    pub roles: Vec<String>,
    pub online: bool,
    pub last_seen: Option<String>,
    pub approval_state: String,
    #[serde(default)]
    pub harnesses: Vec<String>,
    /// Harnesses a worker here can install itself, with the worker to ask.
    #[serde(default)]
    pub installable: Vec<InstallableHarness>,
    #[serde(default)]
    pub keys: Vec<VaultDeviceView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallableHarness {
    pub harness_id: String,
    pub name: String,
    pub runtime_id: String,
}

/// A credential's ciphertext, read only for a vault-key rotation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultRotationCredential {
    pub id: String,
    pub profile_id: String,
    pub profile_name: String,
    pub harness_id: String,
    pub harness_name: String,
    pub kind: String,
    pub ciphertext: CredentialCiphertext,
}

/// A broker refresh-token ciphertext that a vault rotation must re-encrypt.
/// The account metadata is for display only; the token is never decrypted here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrokerRotationAccount {
    pub id: String,
    pub harness_id: String,
    pub display_name: String,
    pub ciphertext: CredentialCiphertext,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultRotationView {
    #[serde(default)]
    pub credentials: Vec<VaultRotationCredential>,
    /// Subscription refresh tokens under the same vault key.
    #[serde(default)]
    pub broker_accounts: Vec<BrokerRotationAccount>,
    #[serde(default)]
    pub recipients: Vec<VaultRecipientSummary>,
}

/// One replacement ciphertext keyed by its stable row id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotatedCredential {
    pub id: String,
    pub ciphertext: CredentialCiphertext,
}

/* ------------------------------------------------------------------ */
/* Vault-key rotation                                                  */
/* ------------------------------------------------------------------ */

/// One credential to re-encrypt, with its stable row id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialToRotate {
    pub id: String,
    pub ciphertext: CredentialCiphertext,
}

/// One device that should receive the new vault key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotationRecipient {
    pub kind: String,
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
}

/// Re-encrypt every credential under a fresh vault key and re-wrap it for every
/// remaining approved device. No plaintext or key leaves this function.
pub fn prepare_vault_rotation(
    old_vault_key: &str,
    recovery_key: &str,
    credentials: &[CredentialToRotate],
    broker_accounts: &[CredentialToRotate],
    recipients: &[RotationRecipient],
) -> Result<PreparedRotation, String> {
    let new_vault_key = create_vault_key()?;
    let recovery_wrap = wrap_vault_key_for_recovery(&new_vault_key, recovery_key, None, None)?;
    let mut sealed = Vec::with_capacity(recipients.len());
    for recipient in recipients {
        let envelope = seal_vault_key_for_recipient(&new_vault_key, &recipient.public_key, None)?;
        sealed.push(VaultRecipient {
            kind: recipient.kind.clone(),
            id: recipient.id.clone(),
            fingerprint: recipient.fingerprint.clone(),
            envelope,
        });
    }
    let mut rotated = Vec::with_capacity(credentials.len());
    for credential in credentials {
        let mut plaintext = decrypt_harness_credential(old_vault_key, &credential.ciphertext)?;
        let ciphertext = encrypt_harness_credential(&new_vault_key, &plaintext, None);
        plaintext.zeroize();
        rotated.push(RotatedCredential {
            id: credential.id.clone(),
            ciphertext: ciphertext?,
        });
    }
    let mut rotated_broker = Vec::with_capacity(broker_accounts.len());
    for account in broker_accounts {
        let mut plaintext = decrypt_harness_credential(old_vault_key, &account.ciphertext)?;
        let ciphertext = encrypt_harness_credential(&new_vault_key, &plaintext, None);
        plaintext.zeroize();
        rotated_broker.push(RotatedCredential {
            id: account.id.clone(),
            ciphertext: ciphertext?,
        });
    }
    Ok(PreparedRotation {
        vault_key: new_vault_key,
        recovery_wrap,
        recipients: sealed,
        credentials: rotated,
        broker_accounts: rotated_broker,
    })
}

/* ------------------------------------------------------------------ */
/* Encoding                                                            */
/* ------------------------------------------------------------------ */

fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_exact(value: &str, length: usize) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
    if bytes.len() != length || URL_SAFE_NO_PAD.encode(&bytes) != value {
        return None;
    }
    Some(bytes)
}

fn decode_any(value: &str) -> Option<Vec<u8>> {
    if value.is_empty() {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
    if bytes.is_empty() || URL_SAFE_NO_PAD.encode(&bytes) != value {
        return None;
    }
    Some(bytes)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).map_err(|_| "the OS random source is unavailable".to_owned())?;
    Ok(bytes)
}

fn secret_key(value: &str) -> Result<SecretKey, String> {
    let bytes = decode_exact(value, VAULT_KEY_BYTES)
        .ok_or_else(|| "the key is not a 32-byte base64url value".to_owned())?;
    let mut raw = [0u8; VAULT_KEY_BYTES];
    raw.copy_from_slice(&bytes);
    Ok(SecretKey::from_bytes(raw))
}

fn parse_recipient_public_key(value: &str) -> Result<[u8; VAULT_KEY_BYTES], String> {
    let normalized = normalize_runtime_public_key(value)
        .ok_or_else(|| "the recipient is not a canonical X25519 public key".to_owned())?;
    let body = &normalized["x25519:".len()..];
    let bytes = decode_exact(body, VAULT_KEY_BYTES)
        .ok_or_else(|| "the recipient public key is not 32 bytes".to_owned())?;
    let mut raw = [0u8; VAULT_KEY_BYTES];
    raw.copy_from_slice(&bytes);
    Ok(raw)
}

fn seal_nonce(ephemeral: &[u8; 32], recipient: &[u8; 32]) -> Nonce {
    let mut hasher = Blake2b::<U24>::new();
    hasher.update(ephemeral);
    hasher.update(recipient);
    *Nonce::from_slice(&hasher.finalize())
}

/* ------------------------------------------------------------------ */
/* Vault and recovery keys                                             */
/* ------------------------------------------------------------------ */

/// 32 random bytes, base64url. Stored in the OS secure store, never uploaded.
pub fn create_vault_key() -> Result<String, String> {
    Ok(encode(&random_bytes::<VAULT_KEY_BYTES>()?))
}

/// `VRK-XXXXXXXX-…`, the one-time key a user writes down.
pub fn create_recovery_key() -> Result<String, String> {
    Ok(format_recovery_key(&random_bytes::<RECOVERY_KEY_BYTES>()?))
}

pub fn format_recovery_key(raw: &[u8]) -> String {
    let hex: String = raw.iter().map(|byte| format!("{byte:02X}")).collect();
    let groups: Vec<&str> = hex
        .as_bytes()
        .chunks(RECOVERY_KEY_HEX_GROUP)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect();
    format!("{RECOVERY_KEY_PREFIX}-{}", groups.join("-"))
}

/// Parse a recovery key, tolerating case, spaces and hyphens.
pub fn parse_recovery_key(value: &str) -> Option<[u8; RECOVERY_KEY_BYTES]> {
    let mut body = value.trim();
    if body.len() >= 3 && body.as_bytes()[..3].eq_ignore_ascii_case(RECOVERY_KEY_PREFIX.as_bytes()) {
        body = &body[3..];
        body = body.trim_start_matches(['-', '_']);
    }
    let cleaned: String = body
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '-')
        .collect::<String>()
        .to_ascii_uppercase();
    if cleaned.len() != RECOVERY_KEY_BYTES * 2
        || !cleaned.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let mut out = [0u8; RECOVERY_KEY_BYTES];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&cleaned[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn normalize_recovery_key(value: &str) -> Option<String> {
    parse_recovery_key(value).map(|raw| format_recovery_key(&raw))
}

pub fn is_vault_key(value: &str) -> bool {
    decode_exact(value, VAULT_KEY_BYTES).is_some()
}

/* ------------------------------------------------------------------ */
/* Sealed box                                                          */
/* ------------------------------------------------------------------ */

/// Seal the vault key to one runtime public key.
///
/// `ephemeral_secret` exists for the fixed cross-language vectors; production
/// always passes `None` and gets an OS-random ephemeral key.
pub fn seal_vault_key_for_recipient(
    vault_key: &str,
    recipient_public_key: &str,
    ephemeral_secret: Option<[u8; VAULT_KEY_BYTES]>,
) -> Result<SealedBoxEnvelope, String> {
    let key = decode_exact(vault_key, VAULT_KEY_BYTES)
        .ok_or_else(|| "the vault key is not a 32-byte base64url value".to_owned())?;
    let recipient = parse_recipient_public_key(recipient_public_key)?;
    let ephemeral = ephemeral_secret.map(Ok).unwrap_or_else(random_bytes::<VAULT_KEY_BYTES>)?;
    let ephemeral_secret = SecretKey::from_bytes(ephemeral);
    let ephemeral_public = ephemeral_secret.public_key();
    let nonce = seal_nonce(ephemeral_public.as_bytes(), &recipient);
    let cipher = SalsaBox::new(&PublicKey::from_bytes(recipient), &ephemeral_secret);
    let ciphertext = cipher
        .encrypt(&nonce, key.as_slice())
        .map_err(|_| "the vault key could not be sealed".to_owned())?;
    Ok(SealedBoxEnvelope {
        v: 1,
        alg: SEALED_BOX_ALGORITHM.to_owned(),
        ephemeral_public_key: format!("x25519:{}", encode(ephemeral_public.as_bytes())),
        ciphertext: encode(&ciphertext),
    })
}

/// Open a sealed vault key with the runtime's raw 32-byte secret key.
pub fn open_sealed_vault_key(
    envelope: &SealedBoxEnvelope,
    recipient_secret_key: &str,
) -> Result<String, String> {
    if !envelope.valid() {
        return Err("the sealed vault key is malformed".to_owned());
    }
    let recipient_secret = secret_key(recipient_secret_key)?;
    let recipient_public = recipient_secret.public_key();
    let normalized = normalize_runtime_public_key(&envelope.ephemeral_public_key)
        .ok_or_else(|| "the sealed vault key has an invalid ephemeral key".to_owned())?;
    let ephemeral_bytes = decode_exact(&normalized["x25519:".len()..], VAULT_KEY_BYTES)
        .ok_or_else(|| "the sealed vault key has an invalid ephemeral key".to_owned())?;
    let mut ephemeral_raw = [0u8; VAULT_KEY_BYTES];
    ephemeral_raw.copy_from_slice(&ephemeral_bytes);
    let nonce = seal_nonce(&ephemeral_raw, recipient_public.as_bytes());
    let ciphertext = decode_any(&envelope.ciphertext)
        .ok_or_else(|| "the sealed vault key ciphertext is not base64url".to_owned())?;
    let cipher = SalsaBox::new(&PublicKey::from_bytes(ephemeral_raw), &recipient_secret);
    let opened = cipher
        .decrypt(&nonce, ciphertext.as_slice())
        .map_err(|_| "the sealed vault key was not sealed to this runtime key".to_owned())?;
    if opened.len() != VAULT_KEY_BYTES {
        return Err("the sealed vault key did not contain a 32-byte key".to_owned());
    }
    Ok(encode(&opened))
}

/* ------------------------------------------------------------------ */
/* Credential AEAD                                                     */
/* ------------------------------------------------------------------ */

/// Encrypt one credential under the vault key.
pub fn encrypt_harness_credential(
    vault_key: &str,
    plaintext: &str,
    nonce: Option<[u8; AEAD_NONCE_BYTES]>,
) -> Result<CredentialCiphertext, String> {
    if plaintext.is_empty() {
        return Err("a credential cannot be empty".to_owned());
    }
    if looks_like_refresh_token_login(plaintext) {
        return Err(REFRESH_TOKEN_REFUSAL.to_owned());
    }
    let key = decode_exact(vault_key, VAULT_KEY_BYTES)
        .ok_or_else(|| "the vault key is not a 32-byte base64url value".to_owned())?;
    let nonce = nonce.map(Ok).unwrap_or_else(random_bytes::<AEAD_NONCE_BYTES>)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&key)
        .map_err(|_| "the vault key cannot initialise the credential cipher".to_owned())?;
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plaintext.as_bytes(),
                aad: CREDENTIAL_AAD.as_bytes(),
            },
        )
        .map_err(|_| "the credential could not be encrypted".to_owned())?;
    Ok(CredentialCiphertext {
        v: 1,
        alg: CREDENTIAL_AEAD_ALGORITHM.to_owned(),
        nonce: encode(&nonce),
        ciphertext: encode(&ciphertext),
    })
}

/// Decrypt one credential envelope. #263's runtime consumes this.
pub fn decrypt_harness_credential(
    vault_key: &str,
    envelope: &CredentialCiphertext,
) -> Result<String, String> {
    decrypt_credential_with_aad(vault_key, envelope, CREDENTIAL_AAD)
}

fn decrypt_credential_with_aad(
    vault_key: &str,
    envelope: &CredentialCiphertext,
    aad: &str,
) -> Result<String, String> {
    if !envelope.valid() {
        return Err("the credential ciphertext is malformed".to_owned());
    }
    let key = decode_exact(vault_key, VAULT_KEY_BYTES)
        .ok_or_else(|| "the vault key is not a 32-byte base64url value".to_owned())?;
    let nonce = decode_exact(&envelope.nonce, AEAD_NONCE_BYTES)
        .ok_or_else(|| "the credential nonce is not 24 bytes".to_owned())?;
    let ciphertext = decode_any(&envelope.ciphertext)
        .ok_or_else(|| "the credential ciphertext is not base64url".to_owned())?;
    let cipher = XChaCha20Poly1305::new_from_slice(&key)
        .map_err(|_| "the vault key cannot initialise the credential cipher".to_owned())?;
    let mut plaintext = cipher
        .decrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: ciphertext.as_slice(),
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "the credential could not be decrypted".to_owned())?;
    let text = String::from_utf8(plaintext.clone())
        .map_err(|_| "the credential is not valid UTF-8".to_owned())?;
    plaintext.zeroize();
    Ok(text)
}

/* ------------------------------------------------------------------ */
/* Recovery                                                            */
/* ------------------------------------------------------------------ */

pub fn wrap_vault_key_for_recovery(
    vault_key: &str,
    recovery_key: &str,
    salt: Option<[u8; RECOVERY_SALT_BYTES]>,
    nonce: Option<[u8; AEAD_NONCE_BYTES]>,
) -> Result<RecoveryWrap, String> {
    let key = decode_exact(vault_key, VAULT_KEY_BYTES)
        .ok_or_else(|| "the vault key is not a 32-byte base64url value".to_owned())?;
    let recovery = parse_recovery_key(recovery_key)
        .ok_or_else(|| "the recovery key is not a valid VRK value".to_owned())?;
    let salt = salt.map(Ok).unwrap_or_else(random_bytes::<RECOVERY_SALT_BYTES>)?;
    let nonce = nonce.map(Ok).unwrap_or_else(random_bytes::<AEAD_NONCE_BYTES>)?;
    let kek = recovery_kek(&recovery, &salt)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&kek)
        .map_err(|_| "the recovery key cannot initialise the recovery cipher".to_owned())?;
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: key.as_slice(),
                aad: RECOVERY_AAD.as_bytes(),
            },
        )
        .map_err(|_| "the vault key could not be wrapped for recovery".to_owned())?;
    Ok(RecoveryWrap {
        v: 1,
        alg: RECOVERY_AEAD_ALGORITHM.to_owned(),
        salt: encode(&salt),
        nonce: encode(&nonce),
        ciphertext: encode(&ciphertext),
    })
}

pub fn restore_vault_key(recovery_wrap: &RecoveryWrap, recovery_key: &str) -> Result<String, String> {
    if !recovery_wrap.valid() {
        return Err("the recovery wrap is malformed".to_owned());
    }
    let recovery = parse_recovery_key(recovery_key)
        .ok_or_else(|| "the recovery key is not a valid VRK value".to_owned())?;
    let salt = decode_exact(&recovery_wrap.salt, RECOVERY_SALT_BYTES)
        .ok_or_else(|| "the recovery salt is not 16 bytes".to_owned())?;
    let nonce = decode_exact(&recovery_wrap.nonce, AEAD_NONCE_BYTES)
        .ok_or_else(|| "the recovery nonce is not 24 bytes".to_owned())?;
    let ciphertext = decode_any(&recovery_wrap.ciphertext)
        .ok_or_else(|| "the recovery ciphertext is not base64url".to_owned())?;
    let mut raw_salt = [0u8; RECOVERY_SALT_BYTES];
    raw_salt.copy_from_slice(&salt);
    let kek = recovery_kek(&recovery, &raw_salt)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&kek)
        .map_err(|_| "the recovery key cannot initialise the recovery cipher".to_owned())?;
    let opened = cipher
        .decrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: ciphertext.as_slice(),
                aad: RECOVERY_AAD.as_bytes(),
            },
        )
        .map_err(|_| "the recovery key does not open this vault; check the key and try again".to_owned())?;
    if opened.len() != VAULT_KEY_BYTES {
        return Err("the recovery wrap did not contain a 32-byte vault key".to_owned());
    }
    Ok(encode(&opened))
}

fn recovery_kek(recovery: &[u8; RECOVERY_KEY_BYTES], salt: &[u8; RECOVERY_SALT_BYTES]) -> Result<[u8; 32], String> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), recovery);
    let mut kek = [0u8; 32];
    hkdf.expand(RECOVERY_INFO.as_bytes(), &mut kek)
        .map_err(|_| "the recovery key could not be derived".to_owned())?;
    Ok(kek)
}

/* ------------------------------------------------------------------ */
/* Tests: the shared cross-language vectors                            */
/* ------------------------------------------------------------------ */

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Vectors {
        vault_key: String,
        recipient_a: RecipientVector,
        recipient_b: RecipientVector,
        ephemeral_secret_key: String,
        sealed_for_a: SealedBoxEnvelope,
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
        nonce: String,
        envelope: CredentialCiphertext,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecoveryVector {
        key: String,
        salt: String,
        nonce: String,
        wrap: RecoveryWrap,
    }

    fn vectors() -> Vectors {
        serde_json::from_str(include_str!(
            "../../../../packages/contracts/src/harness-credentials.vectors.json"
        ))
        .expect("the shared credential vectors parse")
    }

    fn array<const N: usize>(value: &str) -> [u8; N] {
        let bytes = decode_exact(value, N).expect("vector bytes");
        let mut out = [0u8; N];
        out.copy_from_slice(&bytes);
        out
    }

    #[test]
    fn sealed_boxes_match_the_contract_vectors_and_open_with_the_secret() {
        let v = vectors();
        let ephemeral = array::<VAULT_KEY_BYTES>(&v.ephemeral_secret_key);
        assert_eq!(
            seal_vault_key_for_recipient(&v.vault_key, &v.recipient_a.public_key, Some(ephemeral))
                .unwrap(),
            v.sealed_for_a
        );
        assert_eq!(
            seal_vault_key_for_recipient(&v.vault_key, &v.recipient_b.public_key, Some(ephemeral))
                .unwrap(),
            v.sealed_for_b
        );
        assert_eq!(
            open_sealed_vault_key(&v.sealed_for_a, &v.recipient_a.secret_key).unwrap(),
            v.vault_key
        );
        assert_eq!(
            open_sealed_vault_key(&v.sealed_for_b, &v.recipient_b.secret_key).unwrap(),
            v.vault_key
        );
        assert!(open_sealed_vault_key(&v.sealed_for_a, &v.recipient_b.secret_key).is_err());
    }

    #[test]
    fn the_credential_aead_matches_the_contract_vector() {
        let v = vectors();
        let nonce = array::<AEAD_NONCE_BYTES>(&v.credential.nonce);
        assert_eq!(
            encrypt_harness_credential(&v.vault_key, &v.credential.plaintext, Some(nonce)).unwrap(),
            v.credential.envelope
        );
        assert_eq!(
            decrypt_harness_credential(&v.vault_key, &v.credential.envelope).unwrap(),
            v.credential.plaintext
        );
        assert!(decrypt_credential_with_aad(&v.vault_key, &v.credential.envelope, "another domain").is_err());
        assert!(!serde_json::to_string(&v.credential.envelope)
            .unwrap()
            .contains(&v.credential.plaintext));
    }

    #[test]
    fn the_recovery_wrap_matches_and_restores() {
        let v = vectors();
        let salt = array::<RECOVERY_SALT_BYTES>(&v.recovery.salt);
        let nonce = array::<AEAD_NONCE_BYTES>(&v.recovery.nonce);
        assert_eq!(
            wrap_vault_key_for_recovery(&v.vault_key, &v.recovery.key, Some(salt), Some(nonce))
                .unwrap(),
            v.recovery.wrap
        );
        assert_eq!(
            restore_vault_key(&v.recovery.wrap, &v.recovery.key).unwrap(),
            v.vault_key
        );
        assert!(restore_vault_key(&v.recovery.wrap, &format_recovery_key(&[0xff; 32])).is_err());
    }

    #[test]
    fn recovery_keys_are_human_readable_and_normalise() {
        let raw = [0x10u8; RECOVERY_KEY_BYTES];
        let text = format_recovery_key(&raw);
        assert_eq!(text.len(), "VRK-".len() + 8 * 8 + 7);
        assert_eq!(parse_recovery_key(&text), Some(raw));
        assert_eq!(parse_recovery_key(&text.to_lowercase().replace('-', " ")), Some(raw));
        assert_eq!(normalize_recovery_key(&text.to_lowercase()), Some(text));
        assert!(parse_recovery_key("VRK-nope").is_none());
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
        assert_eq!(pasted_secret("  sk-ant-oat01-AbC\n  dEf_123\r\n  xyz \n"), "sk-ant-oat01-AbCdEf_123xyz");
        assert_eq!(pasted_secret("sk-live-1"), "sk-live-1");
        assert_eq!(pasted_secret(" \n"), "");
    }

    #[test]
    fn refresh_token_logins_are_refused() {
        for blob in [
            r#"{"claudeAiOauth":{"accessToken":"a","refreshToken":"r"}}"#,
            r#"{"tokens":{"access_token":"a","refresh_token":"r"}}"#,
        ] {
            assert!(looks_like_refresh_token_login(blob));
            assert_eq!(refresh_token_refusal(blob), Some(REFRESH_TOKEN_REFUSAL));
        }
        assert!(!looks_like_refresh_token_login("sk-ant-oat01-abc"));
        assert!(!looks_like_refresh_token_login("sk-proj-abc"));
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
        let spec = CredentialSpec::for_harness(&harness).expect("the vault method becomes the spec");
        assert_eq!(spec.kind, "acme_api_key");
        assert_eq!(spec.env_var, "ACME_API_KEY");
        assert_eq!(spec.label, "Acme API key");
        assert_eq!(spec.max_length, 128);
        let bare: crate::api::Harness = serde_json::from_value(serde_json::json!({"id": "plain", "name": "Plain"})).unwrap();
        assert_eq!(CredentialSpec::for_harness(&bare), None, "no definition, no credential");
    }

    #[test]
    fn vault_rotation_re_encrypts_every_credential_and_rewraps_the_remaining_devices() {
        let v = vectors();
        let prepared = prepare_vault_rotation(
            &v.vault_key,
            &v.recovery.key,
            &[CredentialToRotate {
                id: "cred_1".into(),
                ciphertext: v.credential.envelope.clone(),
            }],
            &[CredentialToRotate {
                id: "br_1".into(),
                ciphertext: v.credential.envelope.clone(),
            }],
            &[RotationRecipient {
                kind: "runtime".into(),
                id: "rt_a".into(),
                fingerprint: Some("rtfp-1111-2222-3333-4444-5555".into()),
                public_key: v.recipient_a.public_key.clone(),
            }],
        )
        .expect("rotation prepares");

        assert_ne!(prepared.vault_key, v.vault_key);
        assert_eq!(prepared.credentials.len(), 1);
        assert_eq!(prepared.broker_accounts.len(), 1);
        assert_eq!(prepared.recipients.len(), 1);

        // The remaining device opens the new key and reads the new ciphertext.
        let opened = open_sealed_vault_key(&prepared.recipients[0].envelope, &v.recipient_a.secret_key)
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

        // The old key cannot read the rotated value, and the recovery key still
        // restores the new vault key.
        assert!(decrypt_harness_credential(&v.vault_key, &prepared.credentials[0].ciphertext).is_err());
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
            &[CredentialToRotate {
                id: "cred_1".into(),
                ciphertext: broken,
            }],
            &[],
            &[],
        );
        assert!(error.is_err());
    }

    #[test]
    fn malformed_envelopes_are_refused() {
        let v = vectors();
        assert!(v.sealed_for_a.valid());
        assert!(!SealedBoxEnvelope {
            alg: "rsa".into(),
            ..v.sealed_for_a.clone()
        }
        .valid());
        assert!(v.credential.envelope.valid());
        assert!(!CredentialCiphertext {
            nonce: "short".into(),
            ..v.credential.envelope.clone()
        }
        .valid());
        assert!(v.recovery.wrap.valid());
        assert!(!RecoveryWrap {
            salt: "short".into(),
            ..v.recovery.wrap
        }
        .valid());
    }
}
