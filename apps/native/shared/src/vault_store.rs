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

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::harness_credentials::{
    create_recovery_key, create_vault_key, format_recovery_key, is_vault_key, parse_recovery_key,
};

pub const VAULT_SERVICE: &str = "tech.kadima.autopilot.native.vault";
pub const VAULT_KEY_ACCOUNT: &str = "vault-key";
pub const RECOVERY_KEY_ACCOUNT: &str = "vault-recovery-key";

/// A small, write-once secure store for the vault.
pub trait SecretStore: Send + Sync {
    /// Short name for diagnostics: `keychain`, `libsecret`, `dpapi`, `file`.
    fn kind(&self) -> &'static str;
    fn read(&self, account: &str) -> Result<Option<String>, String>;
    fn write(&self, account: &str, secret: &str) -> Result<(), String>;
}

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

fn run(
    command: &str,
    args: &[&str],
    input: Option<&str>,
) -> Result<(bool, String, String), String> {
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| format!("could not run {command}"))?;
    if let Some(input) = input {
        child
            .stdin
            .take()
            .ok_or_else(|| format!("could not write to {command}"))?
            .write_all(input.as_bytes())
            .map_err(|_| format!("could not write to {command}"))?;
    } else if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"");
    }
    let output = child
        .wait_with_output()
        .map_err(|_| format!("could not finish {command}"))?;
    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    ))
}

#[cfg(target_os = "macos")]
pub struct KeychainStore;

#[cfg(target_os = "macos")]
impl SecretStore for KeychainStore {
    fn kind(&self) -> &'static str {
        "keychain"
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        let (ok, stdout, stderr) = run(
            "security",
            &[
                "find-generic-password",
                "-s",
                VAULT_SERVICE,
                "-a",
                account,
                "-w",
            ],
            None,
        )?;
        if ok {
            let value = stdout.trim();
            return Ok((!value.is_empty()).then(|| value.to_owned()));
        }
        // A missing item is not an error. Anything else (a locked keychain, a
        // denied prompt) must fail: treating it as missing would overwrite the
        // user's vault with a fresh key.
        if stderr.to_ascii_lowercase().contains("could not be found")
            || stderr
                .to_ascii_lowercase()
                .contains("specified item could not be found")
        {
            return Ok(None);
        }
        Err("could not read the vault key from the macOS Keychain".to_owned())
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        let (ok, _, _) = run(
            "security",
            &[
                "add-generic-password",
                "-U",
                "-s",
                VAULT_SERVICE,
                "-a",
                account,
                "-w",
                secret,
            ],
            None,
        )?;
        if ok {
            Ok(())
        } else {
            Err("could not save the vault key to the macOS Keychain".to_owned())
        }
    }
}

#[cfg(target_os = "linux")]
pub struct LibsecretStore;

#[cfg(target_os = "linux")]
impl SecretStore for LibsecretStore {
    fn kind(&self) -> &'static str {
        "libsecret"
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        let (ok, stdout, _) = run(
            "secret-tool",
            &["lookup", "service", VAULT_SERVICE, "account", account],
            None,
        )?;
        if !ok {
            return Ok(None);
        }
        Ok((!stdout.is_empty()).then_some(stdout))
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        let (ok, _, _) = run(
            "secret-tool",
            &[
                "store",
                "--label",
                "Autopilot credential vault",
                "service",
                VAULT_SERVICE,
                "account",
                account,
            ],
            Some(secret),
        )?;
        if ok {
            Ok(())
        } else {
            Err("could not save the vault key to the Secret Service".to_owned())
        }
    }
}

#[cfg(target_os = "linux")]
fn has_secret_tool() -> bool {
    Command::new("secret-tool")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/** A stated fallback for a headless Linux box with no Secret Service. */
pub struct FileStore {
    dir: PathBuf,
}

impl FileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn file(&self, account: &str) -> PathBuf {
        let safe: String = account
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{safe}.key"))
    }
}

impl SecretStore for FileStore {
    fn kind(&self) -> &'static str {
        "file"
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        match std::fs::read_to_string(self.file(account)) {
            Ok(value) => {
                let value = value.trim();
                Ok((!value.is_empty()).then(|| value.to_owned()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("could not read the vault key file".to_owned()),
        }
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|_| "could not create the vault key directory".to_owned())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        }
        let file = self.file(account);
        std::fs::write(&file, secret)
            .map_err(|_| "could not write the vault key file".to_owned())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

/** Read through libsecret, save through it, and use the file store when it fails. */
#[cfg(target_os = "linux")]
pub struct FallbackStore {
    primary: LibsecretStore,
    fallback: FileStore,
}

#[cfg(target_os = "linux")]
impl SecretStore for FallbackStore {
    fn kind(&self) -> &'static str {
        "libsecret"
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        let primary = self.primary.read(account)?;
        if primary.is_some() {
            return Ok(primary);
        }
        self.fallback.read(account)
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        match self.primary.write(account, secret) {
            Ok(()) => Ok(()),
            Err(_) => self.fallback.write(account, secret),
        }
    }
}

/** An in-memory store for unit tests. */
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<String, String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, account: &str) -> bool {
        self.items
            .lock()
            .map(|items| items.contains_key(account))
            .unwrap_or(false)
    }
}

impl SecretStore for MemoryStore {
    fn kind(&self) -> &'static str {
        "memory"
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self
            .items
            .lock()
            .map_err(|_| "the test vault store is poisoned".to_owned())?
            .get(account)
            .cloned())
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        self.items
            .lock()
            .map_err(|_| "the test vault store is poisoned".to_owned())?
            .insert(account.to_owned(), secret.to_owned());
        Ok(())
    }
}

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
    if std::env::var("AUTOPILOT_NATIVE_VAULT_STORE")
        .map(|value| value.eq_ignore_ascii_case("file"))
        .unwrap_or(false)
    {
        return Box::new(FileStore::new(vault_dir()));
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(KeychainStore)
    }
    #[cfg(target_os = "linux")]
    {
        let file = FileStore::new(vault_dir());
        if has_secret_tool() {
            Box::new(FallbackStore {
                primary: LibsecretStore,
                fallback: file,
            })
        } else {
            Box::new(file)
        }
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(DpapiStore::new(vault_dir()))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Box::new(FileStore::new(vault_dir()))
    }
}

#[cfg(target_os = "windows")]
pub struct DpapiStore {
    dir: PathBuf,
}

#[cfg(target_os = "windows")]
impl DpapiStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn file(&self, account: &str) -> PathBuf {
        self.dir.join(format!("{account}.dpapi"))
    }
}

#[cfg(target_os = "windows")]
impl SecretStore for DpapiStore {
    fn kind(&self) -> &'static str {
        "dpapi"
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        let blob = match std::fs::read_to_string(self.file(account)) {
            Ok(blob) => blob,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("could not read the DPAPI vault blob".to_owned()),
        };
        let (ok, stdout, _) = run(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$b=[Console]::In.ReadToEnd();$e=[Convert]::FromBase64String($b.Trim());$p=[System.Security.Cryptography.ProtectedData]::Unprotect($e,$null,[System.Security.Cryptography.DataProtectionScope]::CurrentUser);[Console]::Out.Write([Convert]::ToBase64String($p))",
            ],
            Some(blob.trim()),
        )?;
        if !ok {
            return Err("could not unprotect the vault key with Windows DPAPI".to_owned());
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(stdout.trim())
            .map_err(|_| "could not decode the DPAPI vault key".to_owned())?;
        let value = String::from_utf8(decoded)
            .map_err(|_| "the DPAPI vault key is not UTF-8".to_owned())?;
        Ok((!value.trim().is_empty()).then(|| value.trim().to_owned()))
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|_| "could not create the DPAPI vault directory".to_owned())?;
        let input = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        let (ok, stdout, _) = run(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$b=[Console]::In.ReadToEnd();$p=[Convert]::FromBase64String($b.Trim());$e=[System.Security.Cryptography.ProtectedData]::Protect($p,$null,[System.Security.Cryptography.DataProtectionScope]::CurrentUser);[Console]::Out.Write([Convert]::ToBase64String($e))",
            ],
            Some(&input),
        )?;
        if !ok || stdout.trim().is_empty() {
            return Err("could not protect the vault key with Windows DPAPI".to_owned());
        }
        std::fs::write(self.file(account), stdout.trim())
            .map_err(|_| "could not write the DPAPI vault blob".to_owned())
    }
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
        let store = FileStore::new(&dir);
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
