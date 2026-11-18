//! Per-runtime cryptographic identity.
//!
//! On first start the worker generates an X25519 key pair. The private half
//! is written to the OS secure store and never leaves this process: macOS
//! Keychain (service `tech.kadima.autopilot.runtime`), libsecret on Linux with
//! a mode-600 file fallback for a headless box, DPAPI on Windows, or the file
//! store when `AUTOPILOT_RUNTIME_KEY_STORE=file`. Only the public key and the
//! contract's fingerprint are ever sent to the control plane.
//!
//! The stored value is `v1:` + base64 PKCS#8 DER, the format the TypeScript
//! worker wrote, so an existing runtime keeps its key and its approval.

use std::path::PathBuf;

use anyhow::{anyhow, bail};
use autopilot_contracts::runtime_identity::{normalize_runtime_public_key, runtime_fingerprint, RUNTIME_PUBLIC_KEY_PREFIX};
use autopilot_platform::secret_store::{platform_store, SecretStore, StoreSpec};
use autopilot_worker_kit::paths::home_dir;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use crypto_box::SecretKey;

const STORED_IDENTITY_PREFIX: &str = "v1:";
/// PKCS#8 `PrivateKeyInfo` for X25519 up to the 32 raw key bytes.
const PKCS8_X25519_PREFIX: [u8; 16] = [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20];

pub const RUNTIME_STORE: StoreSpec = StoreSpec { service: "tech.kadima.autopilot.runtime", label: "Autopilot runtime identity", noun: "the runtime identity" };

pub struct RuntimeIdentity {
    /// Canonical `x25519:<base64url>` public key.
    pub public_key: String,
    /// The contract fingerprint, also printed in the worker log.
    pub fingerprint: String,
    /// Raw 32-byte X25519 secret, base64url, for the sealed-box opens. Never
    /// serialized into a request, log or database row.
    pub secret_key: String,
    /// Which store held the private key.
    pub store: String,
}

impl std::fmt::Debug for RuntimeIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeIdentity").field("public_key", &self.public_key).field("fingerprint", &self.fingerprint).finish_non_exhaustive()
    }
}

/// Where the file fallback and DPAPI blobs live.
pub fn runtime_identity_dir() -> PathBuf {
    if let Some(dir) = autopilot_worker_kit::env::var("AUTOPILOT_RUNTIME_KEY_DIR") {
        return PathBuf::from(dir);
    }
    if cfg!(target_os = "windows") {
        let appdata = autopilot_worker_kit::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|| home_dir().join("AppData").join("Roaming"));
        return appdata.join("autopilot").join("runtime-identity");
    }
    let config = autopilot_worker_kit::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".config"));
    config.join("autopilot").join("runtime-identity")
}

/// The platform store, or the file store the environment forces.
pub fn runtime_secret_store() -> anyhow::Result<Box<dyn SecretStore>> {
    let forced = autopilot_worker_kit::env::var("AUTOPILOT_RUNTIME_KEY_STORE");
    match forced.as_deref() {
        None | Some("auto") => Ok(platform_store(RUNTIME_STORE, runtime_identity_dir(), false)),
        Some("file") => Ok(platform_store(RUNTIME_STORE, runtime_identity_dir(), true)),
        Some(other) => bail!("unknown AUTOPILOT_RUNTIME_KEY_STORE={other}; use file or auto"),
    }
}

fn identity_from_raw(raw: [u8; 32], store: &str) -> anyhow::Result<RuntimeIdentity> {
    let secret = SecretKey::from_bytes(raw);
    let wire = format!("{RUNTIME_PUBLIC_KEY_PREFIX}{}", URL_SAFE_NO_PAD.encode(secret.public_key().as_bytes()));
    let public_key = normalize_runtime_public_key(&wire).ok_or_else(|| anyhow!("generated an X25519 key that the runtime identity contract rejects"))?;
    let fingerprint = runtime_fingerprint(&public_key).ok_or_else(|| anyhow!("the contract rejected the runtime key"))?;
    Ok(RuntimeIdentity { public_key, fingerprint, secret_key: URL_SAFE_NO_PAD.encode(raw), store: store.to_owned() })
}

fn encode_stored(raw: &[u8; 32]) -> String {
    let mut der = PKCS8_X25519_PREFIX.to_vec();
    der.extend_from_slice(raw);
    format!("{STORED_IDENTITY_PREFIX}{}", STANDARD.encode(der))
}

fn decode_stored(runtime_id: &str, secret: &str, store: &str) -> anyhow::Result<RuntimeIdentity> {
    let Some(encoded) = secret.strip_prefix(STORED_IDENTITY_PREFIX) else {
        bail!("the stored runtime identity for {runtime_id} in {store} is not a supported format");
    };
    let corrupt = || anyhow!("the stored runtime identity for {runtime_id} in {store} is corrupt; remove the item and restart to generate a new key");
    let der = STANDARD.decode(encoded.trim()).map_err(|_| corrupt())?;
    if der.len() != 48 || der[..16] != PKCS8_X25519_PREFIX {
        return Err(corrupt());
    }
    let mut raw = [0u8; 32];
    raw.copy_from_slice(&der[16..]);
    identity_from_raw(raw, store).map_err(|_| corrupt())
}

/// Load the runtime's key pair, generating and storing one on first start.
pub fn load_or_create_runtime_identity(runtime_id: &str, store: &dyn SecretStore) -> anyhow::Result<RuntimeIdentity> {
    let account = format!("runtime-identity:{runtime_id}");
    let stored = store.read(&account).map_err(|_| anyhow!("could not read the runtime identity from {}", store.detail()))?;
    if let Some(stored) = stored {
        return decode_stored(runtime_id, &stored, &store.detail());
    }
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).map_err(|_| anyhow!("the OS random source is unavailable"))?;
    store.write(&account, &encode_stored(&raw)).map_err(|_| anyhow!("could not save a new runtime identity to {}", store.detail()))?;
    identity_from_raw(raw, &store.detail())
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_platform::secret_store::MemoryStore;

    #[test]
    fn a_new_identity_is_stored_once_and_reloaded() {
        let store = MemoryStore::new();
        let created = load_or_create_runtime_identity("rt_test", &store).unwrap();
        assert!(created.public_key.starts_with("x25519:"));
        assert!(created.fingerprint.starts_with("rtfp"));
        let again = load_or_create_runtime_identity("rt_test", &store).unwrap();
        assert_eq!(again.public_key, created.public_key);
        assert_eq!(again.secret_key, created.secret_key);
    }

    #[test]
    fn a_key_the_typescript_worker_stored_still_opens() {
        // PKCS#8 DER of the X25519 private key 0x01 * 32, as Node exported it.
        let store = MemoryStore::new();
        let mut der = PKCS8_X25519_PREFIX.to_vec();
        der.extend_from_slice(&[1u8; 32]);
        store.write("runtime-identity:rt_old", &format!("v1:{}", STANDARD.encode(der))).unwrap();
        let identity = load_or_create_runtime_identity("rt_old", &store).unwrap();
        assert_eq!(identity.secret_key, URL_SAFE_NO_PAD.encode([1u8; 32]));
        assert_eq!(identity.public_key, identity_from_raw([1u8; 32], "x").unwrap().public_key);
    }

    #[test]
    fn a_corrupt_or_foreign_value_is_refused() {
        let store = MemoryStore::new();
        store.write("runtime-identity:rt_bad", "v1:AAAA").unwrap();
        assert!(load_or_create_runtime_identity("rt_bad", &store).unwrap_err().to_string().contains("corrupt"));
        store.write("runtime-identity:rt_v0", "something").unwrap();
        assert!(load_or_create_runtime_identity("rt_v0", &store).unwrap_err().to_string().contains("not a supported format"));
    }
}
