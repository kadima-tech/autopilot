//! The private key lives only in the OS secure store; only the public key and fingerprint reach the control plane.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use crypto_box::SecretKey;

use crate::runtime_identity::{
    normalize_runtime_public_key, runtime_fingerprint, RUNTIME_PUBLIC_KEY_PREFIX,
};
use crate::vault_store::SecretStore;

/// Holds the raw 32-byte secret key.
pub const CLIENT_DEVICE_KEY_ACCOUNT: &str = "client-device-key";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIdentity {
    /// Canonical `x25519:<base64url>` public key.
    pub public_key: String,
    /// `rtfp-…`, the same fingerprint format runtimes use.
    pub fingerprint: String,
}

fn decode_secret(value: &str) -> Option<[u8; 32]> {
    let bytes = URL_SAFE_NO_PAD.decode(value.trim()).ok()?;
    if bytes.len() != 32 || URL_SAFE_NO_PAD.encode(&bytes) != value.trim() {
        return None;
    }
    let mut raw = [0u8; 32];
    raw.copy_from_slice(&bytes);
    Some(raw)
}

fn identity_from_secret(raw: [u8; 32]) -> Result<ClientIdentity, String> {
    let secret = SecretKey::from_bytes(raw);
    let public_key = format!(
        "{RUNTIME_PUBLIC_KEY_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(secret.public_key().as_bytes())
    );
    let normalized = normalize_runtime_public_key(&public_key)
        .ok_or_else(|| "the client device key could not be normalised".to_owned())?;
    let fingerprint = runtime_fingerprint(&normalized)
        .ok_or_else(|| "the client device key could not be fingerprinted".to_owned())?;
    Ok(ClientIdentity {
        public_key: normalized,
        fingerprint,
    })
}

pub fn ensure_client_identity(store: &dyn SecretStore) -> Result<ClientIdentity, String> {
    if let Some(value) = store.read(CLIENT_DEVICE_KEY_ACCOUNT)? {
        let raw = decode_secret(&value).ok_or_else(|| {
            format!(
                "the client device key in {} is corrupt; remove it and approve this device again",
                store.kind()
            )
        })?;
        return identity_from_secret(raw);
    }
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).map_err(|_| "the OS random source is unavailable".to_owned())?;
    let identity = identity_from_secret(raw)?;
    store.write(CLIENT_DEVICE_KEY_ACCOUNT, &URL_SAFE_NO_PAD.encode(raw))?;
    Ok(identity)
}

/// Base64url; `None` before the device has an identity.
pub fn client_secret_key(store: &dyn SecretStore) -> Result<Option<String>, String> {
    Ok(store
        .read(CLIENT_DEVICE_KEY_ACCOUNT)?
        .filter(|value| decode_secret(value).is_some())
        .map(|value| value.trim().to_owned()))
}

/// Idempotent by key.
pub fn register_this_device(
    client: &crate::api::ApiClient,
    store: &dyn SecretStore,
) -> Result<crate::harness_credentials::VaultDeviceView, String> {
    let identity = ensure_client_identity(store)?;
    client
        .register_client_device(
            &device_name(),
            crate::machine::host_name().as_deref(),
            crate::machine::machine_id().as_deref(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            &identity.public_key,
        )
        .map_err(|error| error.message())
}

pub fn load_client_identity(store: &dyn SecretStore) -> Result<Option<ClientIdentity>, String> {
    let Some(value) = store.read(CLIENT_DEVICE_KEY_ACCOUNT)? else {
        return Ok(None);
    };
    let raw = decode_secret(&value)
        .ok_or_else(|| format!("the client device key in {} is corrupt", store.kind()))?;
    identity_from_secret(raw).map(Some)
}

/// Prefers an explicit override, for a machine whose hostname is not meaningful ("localhost").
pub fn device_name() -> String {
    if let Some(name) = std::env::var("AUTOPILOT_DEVICE_NAME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return name.chars().take(120).collect();
    }
    if let Some(name) = crate::machine::computer_name() {
        return name;
    }
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() && value != "localhost" {
                return value.chars().take(120).collect();
            }
        }
    }
    "This device".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault_store::MemoryStore;

    #[test]
    fn the_identity_is_created_once_and_reloaded() {
        let store = MemoryStore::new();
        assert_eq!(load_client_identity(&store).unwrap(), None);
        let created = ensure_client_identity(&store).unwrap();
        assert_eq!(created.public_key.len(), "x25519:".len() + 43);
        assert_eq!(
            runtime_fingerprint(&created.public_key).as_deref(),
            Some(created.fingerprint.as_str())
        );
        assert_eq!(load_client_identity(&store).unwrap(), Some(created.clone()));
        assert_eq!(ensure_client_identity(&store).unwrap(), created);
    }

    #[test]
    fn a_corrupt_secret_is_reported_instead_of_replaced() {
        let store = MemoryStore::new();
        store.write(CLIENT_DEVICE_KEY_ACCOUNT, "not-a-key").unwrap();
        assert!(ensure_client_identity(&store).is_err());
    }

    #[test]
    fn the_device_name_has_a_stable_fallback() {
        let name = device_name();
        assert!(!name.trim().is_empty());
        assert!(name.len() <= 120);
    }
}
