use std::collections::BTreeMap;

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::harness_credentials::{open_sealed_value, seal_bytes_for_recipient, SealedBoxEnvelope, AEAD_NONCE_BYTES};
use crate::view;

/// The largest sealed package a run can move with.
pub const MAX_PACKAGE_BYTES: usize = 256 * 1024 * 1024;
/// How long the control plane keeps a sealed package.
pub const PACKAGE_DAYS: i32 = 7;
/// The header with a `PackageKeys` in JSON, beside the package it opens.
pub const PACKAGE_KEYS_HEADER: &str = "x-autopilot-package-keys";
/// The header with the `package_digest` of the encrypted package.
pub const PACKAGE_DIGEST_HEADER: &str = "x-autopilot-package-sha256";

const KEY_BYTES: usize = 32;

/// A computer that may open a run's package.
#[view]
pub struct HandoffRecipient {
    pub runtime_id: String,
    /// Canonical `x25519:` public key.
    pub public_key: String,
}

/// Asks the computer that holds a run to stop its harness and pack the work for another computer; answered by
/// `workspace.exec.result` once it agrees. The run's lease does not change until the control plane has the package.
#[view]
pub struct RunHandoff {
    pub request_id: String,
    pub lease_id: String,
    pub run_id: String,
    pub switch_id: String,
    /// The name of the computer the run moves to.
    pub to: String,
    /// Where the package is sent, with the run's own token.
    pub package_url: String,
    pub recipients: Vec<HandoffRecipient>,
    /// How long the harness may take to end its turn before it is stopped.
    pub grace_ms: i64,
}

/// The work of a run that moved here, or that no computer has finished since it moved.
#[view]
pub struct LeaseHandoff {
    pub switch_id: String,
    pub package_url: String,
    /// The package's key, sealed to this computer.
    pub key: SealedBoxEnvelope,
    /// Hex SHA-256 of the encrypted package.
    pub sha256: String,
    /// The name of the computer it comes from.
    pub from: String,
    /// What the agent asked for, in words.
    pub needs: String,
    pub why: String,
    /// The conversation as the control plane has it, for a harness that cannot continue the original.
    pub history: String,
}

/// The run stays on the computer it is on, because its work could not be packed.
#[view]
pub struct HandoffDeclined {
    pub reason: String,
}

/// What came of handing a run over.
#[view]
pub struct HandoffAnswer {
    /// Null while the control plane is still moving the lease: ask again.
    pub moved: Option<bool>,
    /// Why the run did not move.
    pub reason: Option<String>,
}

/// The package's key for each computer that may open it, by runtime id.
pub type PackageKeys = BTreeMap<String, SealedBoxEnvelope>;

pub struct SealedPackage {
    pub bytes: Vec<u8>,
    pub keys: PackageKeys,
}

pub fn package_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn aad(switch_id: &str) -> String {
    format!("autopilot.handoff.v1:{switch_id}")
}

/// Encrypts a package with a new key, and seals that key to every recipient. The control plane can open neither.
pub fn seal_package(switch_id: &str, plain: &[u8], recipients: &[HandoffRecipient]) -> Result<SealedPackage, String> {
    let (mut key, mut nonce) = ([0u8; KEY_BYTES], [0u8; AEAD_NONCE_BYTES]);
    getrandom::getrandom(&mut key).and_then(|()| getrandom::getrandom(&mut nonce)).map_err(|err| err.to_string())?;
    let mut keys = PackageKeys::new();
    for recipient in recipients {
        keys.insert(recipient.runtime_id.clone(), seal_bytes_for_recipient(&key, &recipient.public_key, None)?);
    }
    let cipher = XChaCha20Poly1305::new_from_slice(&key).map_err(|err| err.to_string())?;
    let sealed = cipher.encrypt(XNonce::from_slice(&nonce), Payload { msg: plain, aad: aad(switch_id).as_bytes() }).map_err(|_| "the package could not be encrypted")?;
    Ok(SealedPackage { bytes: [nonce.as_slice(), &sealed].concat(), keys })
}

pub fn open_package(switch_id: &str, sealed: &[u8], key: &SealedBoxEnvelope, recipient_secret_key: &str) -> Result<Vec<u8>, String> {
    open_package_with(switch_id, sealed, &open_sealed_value(key, recipient_secret_key)?)
}

/// Opens a package with its key, for a device whose host opened the key.
pub fn open_package_with(switch_id: &str, sealed: &[u8], key: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).map_err(|_| "the package's key is malformed")?;
    let (nonce, body) = sealed.split_at_checked(AEAD_NONCE_BYTES).ok_or("the package is cut short")?;
    cipher.decrypt(XNonce::from_slice(nonce), Payload { msg: body, aad: aad(switch_id).as_bytes() }).map_err(|_| "the package could not be decrypted".to_owned())
}

/// The package keys in a request header, or why they cannot be read.
pub fn read_package_keys(header: &str) -> Result<PackageKeys, String> {
    let keys: PackageKeys = serde_json::from_str::<Value>(header).and_then(serde_json::from_value).map_err(|_| "the package's keys cannot be read".to_owned())?;
    if keys.is_empty() || !keys.values().all(SealedBoxEnvelope::valid) {
        return Err("the package's keys cannot be read".into());
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness_credentials::{create_vault_key, sealed_box_public_key_for};

    #[test]
    fn only_a_recipient_opens_a_package_and_only_as_the_switch_it_was_sealed_for() {
        let secrets: Vec<String> = (0..3).map(|_| create_vault_key().unwrap()).collect();
        let recipient = |id: &str, secret: &str| HandoffRecipient { runtime_id: id.into(), public_key: sealed_box_public_key_for(secret).unwrap() };
        let sealed = seal_package("sw_1", b"the work", &[recipient("rt_a", &secrets[0]), recipient("rt_b", &secrets[1])]).unwrap();
        assert!(!sealed.bytes.windows(8).any(|part| part == b"the work"));
        let keys = read_package_keys(&serde_json::to_string(&sealed.keys).unwrap()).unwrap();
        for (id, secret) in [("rt_a", &secrets[0]), ("rt_b", &secrets[1])] {
            assert_eq!(open_package("sw_1", &sealed.bytes, &keys[id], secret).unwrap(), b"the work");
        }
        assert!(open_package("sw_1", &sealed.bytes, &keys["rt_a"], &secrets[2]).is_err());
        assert!(open_package("sw_2", &sealed.bytes, &keys["rt_a"], &secrets[0]).is_err());
        assert!(open_package("sw_1", &sealed.bytes[..10], &keys["rt_a"], &secrets[0]).is_err());
        assert!(read_package_keys("{}").is_err() && read_package_keys("no").is_err());
    }
}
