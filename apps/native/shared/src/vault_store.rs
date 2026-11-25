//! Where the native app keeps the vault key and recovery key.
//!
//! The two values never leave this module in a request or a log. The default
//! store is the OS secure store:
//!
//! - macOS: the login Keychain through `security`;
//! - Linux: libsecret / Secret Service through `secret-tool`, with a stated
//!   mode-600 file fallback for a headless box without a daemon;
//! - Windows: DPAPI (CurrentUser) around a stored blob;
//! - `AUTOPILOT_NATIVE_VAULT_STORE=file` forces the file store for tests and
//!   headless CI.
//!
//! A test can inject a [`MemoryStore`] instead. Only the vault key and the
//! recovery key are stored here; credential ciphertext lives on the control
//! plane.

use std::path::{Path, PathBuf};

use crate::harness_credentials::{
    create_recovery_key, create_vault_key, format_recovery_key, is_vault_key, parse_recovery_key,
};

pub const VAULT_SERVICE: &str = "tech.kadima.autopilot.native.vault";
pub const VAULT_KEY_ACCOUNT: &str = "vault-key";
pub const RECOVERY_KEY_ACCOUNT: &str = "vault-recovery-key";

/** The keys of one vault. Both values are secrets; neither is serializable. */
#[derive(Clone)]
pub struct VaultState {
    pub vault_key: String,
    pub recovery_key: String,
}

/** Read the stored vault, or `None` when this device has never created one. */
pub fn load_vault(store: &dyn SecretStore) -> Result<Option<VaultState>, String> {
    let Some(vault_key) = store.read(VAULT_KEY_ACCOUNT)? else {
        return Ok(None);
    };
    if !is_vault_key(&vault_key) {
        return Err(format!(
            "the stored vault key in {} is corrupt; restore it from the recovery key",
            store.kind()
        ));
    }
    let recovery_key = store.read(RECOVERY_KEY_ACCOUNT)?.ok_or_else(|| {
        format!(
            "the vault key in {} has no recovery key beside it; restore it from the recovery key",
            store.kind()
        )
    })?;
    if parse_recovery_key(&recovery_key).is_none() {
        return Err(format!(
            "the stored recovery key in {} is corrupt",
            store.kind()
        ));
    }
    Ok(Some(VaultState {
        vault_key,
        recovery_key,
    }))
}

/** Load the vault, creating the key and recovery key on first use. */
pub fn ensure_vault(store: &dyn SecretStore) -> Result<VaultState, String> {
    if let Some(state) = load_vault(store)? {
        return Ok(state);
    }
    let state = VaultState {
        vault_key: create_vault_key()?,
        recovery_key: create_recovery_key()?,
    };
    persist_vault(store, &state)?;
    Ok(state)
}

/** Save both keys. Called on first creation and after a recovery. */
pub fn persist_vault(store: &dyn SecretStore, state: &VaultState) -> Result<(), String> {
    if !is_vault_key(&state.vault_key) {
        return Err("the vault key is not a 32-byte base64url value".to_owned());
    }
    if parse_recovery_key(&state.recovery_key).is_none() {
        return Err("the recovery key is not a valid VRK value".to_owned());
    }
    store.write(VAULT_KEY_ACCOUNT, &state.vault_key)?;
    store.write(RECOVERY_KEY_ACCOUNT, &state.recovery_key)?;
    Ok(())
}

/** Replace a missing vault with the key opened by the user's recovery key. */
pub fn restore_vault(
    store: &dyn SecretStore,
    vault_key: &str,
    recovery_key: &str,
) -> Result<VaultState, String> {
    if !is_vault_key(vault_key) {
        return Err("the recovered vault key is not a 32-byte base64url value".to_owned());
    }
    let normalized = format_recovery_key(
        &parse_recovery_key(recovery_key)
            .ok_or_else(|| "the recovery key is not a valid VRK value".to_owned())?,
    );
    let state = VaultState {
        vault_key: vault_key.to_owned(),
        recovery_key: normalized,
    };
    persist_vault(store, &state)?;
    Ok(state)
}

/* ------------------------------------------------------------------ */
/* Platform stores                                                     */
/* ------------------------------------------------------------------ */

use autopilot_platform::secret_store::{platform_store, StoreSpec};
pub use autopilot_platform::secret_store::{FileStore, MemoryStore, SecretStore};

/// The native vault's keychain service, Secret Service label and error noun.
pub const VAULT_STORE: StoreSpec = StoreSpec {
    service: VAULT_SERVICE,
    label: "Autopilot credential vault",
    noun: "the vault key",
};

pub fn vault_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AUTOPILOT_NATIVE_VAULT_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir.trim());
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    if cfg!(target_os = "macos") {
        Path::new(&home)
            .join("Library")
            .join("Application Support")
            .join("Autopilot")
            .join("native-vault")
    } else if cfg!(target_os = "windows") {
        let appdata = std::env::var("APPDATA").unwrap_or_else(|_| home.clone());
        Path::new(&appdata).join("autopilot").join("native-vault")
    } else {
        let data =
            std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share"));
        Path::new(&data).join("autopilot").join("native-vault")
    }
}

/// The platform store, or a forced file store for tests/headless CI.
pub fn default_store() -> Box<dyn SecretStore> {
    let force_file = std::env::var("AUTOPILOT_NATIVE_VAULT_STORE")
        .map(|value| value.eq_ignore_ascii_case("file"))
        .unwrap_or(false);
    platform_store(VAULT_STORE, vault_dir(), force_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness_credentials::{create_recovery_key, is_vault_key, parse_recovery_key};

    #[test]
    fn the_first_vault_is_created_once_and_reloaded() {
        let store = MemoryStore::new();
        let created = ensure_vault(&store).unwrap();
        assert!(is_vault_key(&created.vault_key));
        assert!(parse_recovery_key(&created.recovery_key).is_some());
        let again = ensure_vault(&store).unwrap();
        assert_eq!(again.vault_key, created.vault_key);
        assert_eq!(again.recovery_key, created.recovery_key);
    }

    #[test]
    fn a_fresh_device_restores_the_same_vault() {
        let old = MemoryStore::new();
        let created = ensure_vault(&old).unwrap();
        let fresh = MemoryStore::new();
        assert!(load_vault(&fresh).unwrap().is_none());
        let restored = restore_vault(&fresh, &created.vault_key, &created.recovery_key).unwrap();
        assert_eq!(restored.vault_key, created.vault_key);
        assert_eq!(
            load_vault(&fresh).unwrap().unwrap().vault_key,
            created.vault_key
        );
    }

    #[test]
    fn a_corrupt_vault_is_reported_instead_of_replaced() {
        let store = MemoryStore::new();
        store.write(VAULT_KEY_ACCOUNT, "not-a-key").unwrap();
        let error = match load_vault(&store) {
            Err(error) => error,
            Ok(_) => panic!("a corrupt vault must not be accepted"),
        };
        assert!(error.contains("corrupt"));
    }

    #[test]
    fn the_file_store_writes_mode_600() {
        let dir = std::env::temp_dir().join(format!("autopilot-vault-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = FileStore::new(&dir, VAULT_STORE.noun);
        assert!(store.read(VAULT_KEY_ACCOUNT).unwrap().is_none());
        store.write(VAULT_KEY_ACCOUNT, "secret").unwrap();
        assert_eq!(
            store.read(VAULT_KEY_ACCOUNT).unwrap().as_deref(),
            Some("secret")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("vault-key.key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_created_vault_round_trips_through_the_recovery_key() {
        let store = MemoryStore::new();
        let created = ensure_vault(&store).unwrap();
        let replacement = create_recovery_key().unwrap();
        let restored = restore_vault(&store, &created.vault_key, &replacement).unwrap();
        assert_eq!(restored.recovery_key, replacement);
    }
}
