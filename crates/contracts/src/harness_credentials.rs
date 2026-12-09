//! Harness credentials (`harness-credentials.ts`).
//!
//! The scheme is defined once; the API, the worker and the native app all use
//! this implementation:
//!
//! - vault key -> approved runtime: libsodium sealed box (`crypto_box`), with
//!   the nonce derived as BLAKE2b-24(ephemeral pk || recipient pk);
//! - credential: XChaCha20-Poly1305 IETF under the vault key;
//! - recovery: HKDF-SHA256(recovery key) -> XChaCha20-Poly1305 over the vault
//!   key.
//!
//! `harness-credentials.vectors.json` is shared with the TypeScript tests, so
//! both implementations are held to the same bytes.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use blake2::digest::consts::U24;
use blake2::{Blake2b, Digest};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use crypto_box::{Nonce, PublicKey, SalsaBox, SecretKey};
use hkdf::Hkdf;
use serde_json::Value;
use sha2::Sha256;
use zeroize::Zeroize;

use crate::harnesses::{harness_definitions, CredentialStorage};
use crate::runtime_identity::normalize_runtime_public_key;
use crate::schema::Schema;
use crate::{contract, view};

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

/// One headless credential kind, as a harness declares it (its first vault
/// credential method).
#[view]
pub struct HarnessCredentialSpec {
    pub harness_id: String,
    pub kind: String,
    /// What the native form calls it.
    pub label: String,
    /// The environment variable the run receives.
    pub env_var: String,
    pub placeholder: String,
    pub help: String,
    pub max_length: u32,
}

/// The vault credentials each harness in effect declares, one per harness, in catalog order.
pub fn harness_credential_specs() -> Vec<HarnessCredentialSpec> {
    harness_definitions()
        .iter()
        .filter_map(|definition| {
            let method = definition
                .credentials()
                .iter()
                .find(|method| method.storage == CredentialStorage::Vault && method.kind.is_some() && method.env_var.is_some())?;
            Some(HarnessCredentialSpec {
                harness_id: definition.id().to_string(),
                kind: method.kind.clone()?,
                label: method.field_label.clone().unwrap_or_else(|| method.label.clone()),
                env_var: method.env_var.clone()?,
                placeholder: method.placeholder.clone().unwrap_or_default(),
                help: method.help.clone().unwrap_or_else(|| method.description.clone()),
                max_length: method.max_length.unwrap_or(4096),
            })
        })
        .collect()
}

pub fn credential_spec_for_harness(harness_id: &str) -> Option<HarnessCredentialSpec> {
    harness_credential_specs().into_iter().find(|spec| spec.harness_id == harness_id)
}

pub fn credential_spec_for_kind(kind: &str) -> Option<HarnessCredentialSpec> {
    harness_credential_specs().into_iter().find(|spec| spec.kind == kind)
}

pub fn is_harness_credential_kind(value: &str) -> bool {
    credential_spec_for_kind(value).is_some()
}

fn credential_kind_in_effect(value: &Value) -> Vec<crate::schema::Issue> {
    if value.as_str().is_some_and(is_harness_credential_kind) {
        Vec::new()
    } else {
        vec![crate::schema::Issue::custom(Vec::new(), "No harness in effect stores a credential of this kind")]
    }
}

/// `HarnessCredentialKindSchema`: a credential kind some harness in effect
/// declares, checked when a value is parsed.
pub fn harness_credential_kind_schema() -> Schema {
    Schema::refine(Schema::string(), credential_kind_in_effect)
}

/* ------------------------------------------------------------------ */
/* Refresh-token refusal                                               */
/* ------------------------------------------------------------------ */

/// Why a stored sign-in cannot be attached: a headless run cannot renew a
/// refresh token.
pub const REFRESH_TOKEN_REFUSAL: &str = "Claude keychain logins and Codex auth.json hold refresh tokens that a headless run cannot renew. Enter CLAUDE_CODE_OAUTH_TOKEN or an API key instead.";

/// A file that is a refresh-token login rather than headless configuration:
/// the id of the (first) harness that declares it in `configLayout.loginFiles`.
pub fn refresh_token_login_file(file_path: &str) -> Option<String> {
    let base = file_path.trim().rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase();
    if base.is_empty() {
        return None;
    }
    harness_definitions()
        .iter()
        .find(|definition| {
            definition
                .config_layout
                .as_ref()
                .and_then(|layout| layout.login_files.as_ref())
                .is_some_and(|files| files.contains(&base))
        })
        .map(|definition| definition.id().to_string())
}

fn login_field_pattern() -> &'static regex::Regex {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| regex::Regex::new(r#""?(claudeAiOauth|refresh_token|refreshToken|access_token|accessToken)"?\s*:"#).unwrap())
}

/// Whether a pasted value is a refresh-token login blob (the JSON shapes Claude
/// Code and Codex write), rather than a headless token.
pub fn looks_like_refresh_token_login(value: &str) -> bool {
    let text = crate::js::trim(value);
    if text.is_empty() {
        return false;
    }
    if login_field_pattern().is_match(text) {
        return true;
    }
    if !text.starts_with('{') {
        return false;
    }
    match serde_json::from_str::<Value>(text) {
        Ok(parsed) => is_refresh_login_object(&parsed),
        // Malformed JSON that names the fields is still a login blob.
        Err(_) => {
            let lower = text.to_lowercase();
            ["claudeaioauth", "refresh_token", "refreshtoken"].iter().any(|needle| lower.contains(needle))
        }
    }
}

fn is_refresh_login_object(value: &Value) -> bool {
    let Some(record) = value.as_object() else { return false };
    record.contains_key("claudeAiOauth")
        || record.contains_key("refresh_token")
        || record.contains_key("refreshToken")
        || record.get("tokens").is_some_and(|tokens| tokens.is_object() || tokens.is_array())
        || record.contains_key("access_token")
        || record.contains_key("accessToken")
}

/// The refusal sentence, or `None` when `value` is safe to treat as a token.
pub fn refresh_token_refusal(value: &str) -> Option<&'static str> {
    looks_like_refresh_token_login(value).then_some(REFRESH_TOKEN_REFUSAL)
}

/* ------------------------------------------------------------------ */
/* Envelopes                                                           */
/* ------------------------------------------------------------------ */

#[contract(derive(Eq))]
pub struct SealedBoxEnvelope {
    #[contract(literal = 1)]
    pub v: u8,
    #[contract(literal = SEALED_BOX_ALGORITHM)]
    pub alg: String,
    #[contract(id)]
    pub ephemeral_public_key: String,
    #[contract(id)]
    pub ciphertext: String,
}

impl SealedBoxEnvelope {
    /// `isSealedBoxEnvelope`: well-formed down to the bytes.
    pub fn valid(&self) -> bool {
        self.v == 1
            && self.alg == SEALED_BOX_ALGORITHM
            && normalize_runtime_public_key(&self.ephemeral_public_key).is_some()
            && decode_any(&self.ciphertext).is_some()
    }
}

#[contract(derive(Eq))]
pub struct CredentialCiphertext {
    #[contract(literal = 1)]
    pub v: u8,
    #[contract(literal = CREDENTIAL_AEAD_ALGORITHM)]
    pub alg: String,
    #[contract(id)]
    pub nonce: String,
    #[contract(id)]
    pub ciphertext: String,
}

impl CredentialCiphertext {
    /// `isCredentialCiphertext`.
    pub fn valid(&self) -> bool {
        self.v == 1
            && self.alg == CREDENTIAL_AEAD_ALGORITHM
            && decode_exact(&self.nonce, AEAD_NONCE_BYTES).is_some()
            && decode_any(&self.ciphertext).is_some()
    }
}

#[contract(derive(Eq))]
pub struct RecoveryWrap {
    #[contract(literal = 1)]
    pub v: u8,
    #[contract(literal = RECOVERY_AEAD_ALGORITHM)]
    pub alg: String,
    #[contract(id)]
    pub salt: String,
    #[contract(id)]
    pub nonce: String,
    #[contract(id)]
    pub ciphertext: String,
}

impl RecoveryWrap {
    /// `isRecoveryWrap`.
    pub fn valid(&self) -> bool {
        self.v == 1
            && self.alg == RECOVERY_AEAD_ALGORITHM
            && decode_exact(&self.salt, RECOVERY_SALT_BYTES).is_some()
            && decode_exact(&self.nonce, AEAD_NONCE_BYTES).is_some()
            && decode_any(&self.ciphertext).is_some()
    }
}

/// `isSealedBoxEnvelope` over an untrusted value.
pub fn is_sealed_box_envelope(value: &Value) -> bool {
    serde_json::from_value::<SealedBoxEnvelope>(value.clone()).is_ok_and(|envelope| envelope.valid())
}

/// `isCredentialCiphertext` over an untrusted value.
pub fn is_credential_ciphertext(value: &Value) -> bool {
    serde_json::from_value::<CredentialCiphertext>(value.clone()).is_ok_and(|envelope| envelope.valid())
}

/// `isRecoveryWrap` over an untrusted value.
pub fn is_recovery_wrap(value: &Value) -> bool {
    serde_json::from_value::<RecoveryWrap>(value.clone()).is_ok_and(|wrap| wrap.valid())
}

/* ------------------------------------------------------------------ */
/* Wire shapes                                                         */
/* ------------------------------------------------------------------ */

#[contract]
pub enum VaultRecipientKind {
    Runtime,
    Device,
}

/// One wrapped copy of the vault key for an approved runtime or trusted device.
#[contract(derive(Eq))]
pub struct VaultRecipient {
    pub kind: VaultRecipientKind,
    #[contract(id)]
    pub id: String,
    /// The fingerprint the envelope was sealed to, when known.
    #[contract(id, nullish)]
    pub fingerprint: Option<String>,
    pub envelope: SealedBoxEnvelope,
}

#[view(derive(Eq))]
pub struct VaultRecipientSummary {
    pub kind: VaultRecipientKind,
    pub id: String,
    pub fingerprint: Option<String>,
}

/// Metadata the API may return; never ciphertext or a key.
#[view(derive(Eq))]
pub struct VaultView {
    pub id: String,
    pub recovery_wrap: RecoveryWrap,
    pub recipients: Vec<VaultRecipientSummary>,
    pub created_at: String,
    pub updated_at: String,
}

/// The one credential a lease carries: ciphertext only.
#[view(derive(Eq))]
pub struct LeaseCredential {
    pub profile_id: String,
    pub kind: String,
    pub env_var: String,
    pub ciphertext: CredentialCiphertext,
}

/// One credential the runtime may probe after unwrapping the vault key.
#[view(derive(Eq))]
pub struct HarnessCredentialProbe {
    #[contract(flatten)]
    pub credential: LeaseCredential,
    pub harness_id: String,
}

/// Where a profile's credential stands for the app's readiness display.
#[contract]
pub enum HarnessCredentialStatus {
    None,
    Ready,
    Unreadable,
    Unavailable,
}

impl HarnessCredentialStatus {
    pub fn label(self) -> &'static str {
        match self {
            HarnessCredentialStatus::None => "No credential",
            HarnessCredentialStatus::Ready => "Credential ready",
            HarnessCredentialStatus::Unreadable => "Credential cannot be decrypted",
            HarnessCredentialStatus::Unavailable => "Credential not checked on a runtime",
        }
    }
}

/// One credential attached to a profile. The value lives only as ciphertext.
#[view(derive(Eq))]
pub struct HarnessCredentialSummary {
    pub kind: String,
    pub env_var: String,
    pub created_at: String,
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

/// The canonical public key (`x25519:…`) for a raw X25519 secret key.
pub fn sealed_box_public_key(secret: &[u8; VAULT_KEY_BYTES]) -> String {
    format!("x25519:{}", encode(SecretKey::from_bytes(*secret).public_key().as_bytes()))
}

/// The same for a base64url secret key, as `sealedBoxPublicKey` takes it.
pub fn sealed_box_public_key_for(secret_key_text: &str) -> Result<String, String> {
    Ok(format!("x25519:{}", encode(secret_key(secret_key_text)?.public_key().as_bytes())))
}

/// Seal arbitrary bytes to a recipient public key (libsodium's sealed box).
///
/// `seal_vault_key_for_recipient` is the 32-byte case of this one
/// construction, so the broker's and the runtime's envelopes cannot drift.
/// `ephemeral_secret` exists for the fixed cross-language vectors; production
/// passes `None` and gets an OS-random ephemeral key.
pub fn seal_bytes_for_recipient(
    plaintext: &[u8],
    recipient_public_key: &str,
    ephemeral_secret: Option<[u8; VAULT_KEY_BYTES]>,
) -> Result<SealedBoxEnvelope, String> {
    if plaintext.is_empty() {
        return Err("there is nothing to seal".to_owned());
    }
    let recipient = parse_recipient_public_key(recipient_public_key)?;
    let ephemeral = ephemeral_secret.map(Ok).unwrap_or_else(random_bytes::<VAULT_KEY_BYTES>)?;
    let ephemeral_secret = SecretKey::from_bytes(ephemeral);
    let ephemeral_public = ephemeral_secret.public_key();
    let nonce = seal_nonce(ephemeral_public.as_bytes(), &recipient);
    let cipher = SalsaBox::new(&PublicKey::from_bytes(recipient), &ephemeral_secret);
    let ciphertext = cipher.encrypt(&nonce, plaintext).map_err(|_| "the value could not be sealed".to_owned())?;
    Ok(SealedBoxEnvelope {
        v: 1,
        alg: SEALED_BOX_ALGORITHM.to_owned(),
        ephemeral_public_key: format!("x25519:{}", encode(ephemeral_public.as_bytes())),
        ciphertext: encode(&ciphertext),
    })
}

/// Seal the vault key to one runtime public key.
pub fn seal_vault_key_for_recipient(
    vault_key: &str,
    recipient_public_key: &str,
    ephemeral_secret: Option<[u8; VAULT_KEY_BYTES]>,
) -> Result<SealedBoxEnvelope, String> {
    let key = decode_exact(vault_key, VAULT_KEY_BYTES)
        .ok_or_else(|| "the vault key is not a 32-byte base64url value".to_owned())?;
    seal_bytes_for_recipient(&key, recipient_public_key, ephemeral_secret)
}

/// Open a sealed envelope to its raw bytes with the recipient's raw secret key.
pub fn open_sealed_value(envelope: &SealedBoxEnvelope, recipient_secret_key: &str) -> Result<Vec<u8>, String> {
    if !envelope.valid() {
        return Err("the sealed box is malformed".to_owned());
    }
    let recipient_secret = secret_key(recipient_secret_key)?;
    let recipient_public = recipient_secret.public_key();
    let normalized = normalize_runtime_public_key(&envelope.ephemeral_public_key)
        .ok_or_else(|| "the sealed box has an invalid ephemeral key".to_owned())?;
    let ephemeral_bytes = decode_exact(&normalized["x25519:".len()..], VAULT_KEY_BYTES)
        .ok_or_else(|| "the sealed box has an invalid ephemeral key".to_owned())?;
    let mut ephemeral_raw = [0u8; VAULT_KEY_BYTES];
    ephemeral_raw.copy_from_slice(&ephemeral_bytes);
    let nonce = seal_nonce(&ephemeral_raw, recipient_public.as_bytes());
    let ciphertext =
        decode_any(&envelope.ciphertext).ok_or_else(|| "the sealed box ciphertext is not base64url".to_owned())?;
    let cipher = SalsaBox::new(&PublicKey::from_bytes(ephemeral_raw), &recipient_secret);
    cipher
        .decrypt(&nonce, ciphertext.as_slice())
        .map_err(|_| "the sealed value was not sealed to this key".to_owned())
}

/// Open a sealed vault key with the runtime's raw 32-byte secret key.
pub fn open_sealed_vault_key(envelope: &SealedBoxEnvelope, recipient_secret_key: &str) -> Result<String, String> {
    let opened = open_sealed_value(envelope, recipient_secret_key)?;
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
    encrypt_harness_credential_with_aad(vault_key, plaintext, nonce, CREDENTIAL_AAD)
}

/// [`encrypt_harness_credential`] under another AAD (the broker's refresh tokens).
pub fn encrypt_harness_credential_with_aad(
    vault_key: &str,
    plaintext: &str,
    nonce: Option<[u8; AEAD_NONCE_BYTES]>,
    aad: &str,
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
                aad: aad.as_bytes(),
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

/// Decrypt one credential envelope; the runtime does this for each lease.
pub fn decrypt_harness_credential(vault_key: &str, envelope: &CredentialCiphertext) -> Result<String, String> {
    decrypt_credential_with_aad(vault_key, envelope, CREDENTIAL_AAD)
}

/// [`decrypt_harness_credential`] under another AAD.
pub fn decrypt_credential_with_aad(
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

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
            "../data/harness-credentials.vectors.json"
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

    #[test]
    fn specs_and_login_files_come_from_the_definitions() {
        crate::harnesses::register_fixture_definitions();
        let claude = credential_spec_for_harness("claude").unwrap();
        assert_eq!(claude.env_var, "CLAUDE_CODE_OAUTH_TOKEN");
        assert_eq!(claude.label, "Claude Code OAuth token");
        assert!(is_harness_credential_kind("openai_api_key"));
        assert_eq!(refresh_token_login_file("/home/me/.codex/AUTH.json").as_deref(), Some("codex"));
        assert_eq!(refresh_token_login_file("settings.json"), None);
    }

    #[test]
    fn sealed_values_round_trip_and_name_their_public_key() {
        let v = vectors();
        let secret = array::<VAULT_KEY_BYTES>(&v.recipient_a.secret_key);
        assert_eq!(sealed_box_public_key(&secret), v.recipient_a.public_key);
        let sealed = seal_bytes_for_recipient(b"hello", &v.recipient_a.public_key, None).unwrap();
        assert_eq!(open_sealed_value(&sealed, &v.recipient_a.secret_key).unwrap(), b"hello");
        assert!(seal_bytes_for_recipient(b"", &v.recipient_a.public_key, None).is_err());
    }

    #[test]
    fn every_harness_with_a_headless_credential_has_exactly_one_spec() {
        crate::harnesses::register_fixture_definitions();
        let specs = harness_credential_specs();
        let mut harnesses: Vec<&str> = specs.iter().map(|spec| spec.harness_id.as_str()).collect();
        harnesses.sort();
        assert_eq!(harnesses, ["claude", "codex", "dsh", "grok", "opencode"]);
        for spec in &specs {
            assert_eq!(credential_spec_for_harness(&spec.harness_id).map(|found| found.env_var), Some(spec.env_var.clone()));
            assert_eq!(credential_spec_for_kind(&spec.kind).map(|found| found.harness_id), Some(spec.harness_id.clone()));
            assert!(is_harness_credential_kind(&spec.kind));
            assert!(!spec.help.is_empty(), "{}", spec.harness_id);
        }
        assert_eq!(credential_spec_for_harness("antigravity"), None);
        assert!(!is_harness_credential_kind("plaintext"));
        assert!(REFRESH_TOKEN_REFUSAL.contains("CLAUDE_CODE_OAUTH_TOKEN") && REFRESH_TOKEN_REFUSAL.contains("API key"));
        assert_eq!(refresh_token_refusal("sk-proj-abc"), None);
        assert_eq!(refresh_token_login_file("/home/u/.claude/.credentials.json").as_deref(), Some("claude"));
        assert_eq!(refresh_token_login_file("C:\\Users\\u\\.codex\\auth.json").as_deref(), Some("codex"));
    }
}
