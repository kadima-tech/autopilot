//! The OS secure store for a client's keys.
//!
//! - macOS: the login Keychain through `security`;
//! - Linux: libsecret / Secret Service through `secret-tool`, with a stated
//!   mode-600 file fallback for a headless box without a daemon;
//! - Windows: DPAPI (CurrentUser) around a stored blob;
//! - a forced file store for tests and headless CI.
//!
//! Each client names its own service (the native app's vault, a worker's
//! runtime identity). Nothing here logs or returns a secret in an error.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Which secrets a store holds: its keychain service, the label a Secret
/// Service item carries, and how errors name what could not be read.
#[derive(Debug, Clone, Copy)]
pub struct StoreSpec {
    pub service: &'static str,
    pub label: &'static str,
    /// "the vault key", "the runtime identity".
    pub noun: &'static str,
}

/// A small, write-once secure store.
pub trait SecretStore: Send + Sync {
    /// Short name for diagnostics: `keychain`, `libsecret`, `dpapi`, `file`.
    fn kind(&self) -> &'static str;
    /// Where the secrets live, for a log line; never contains a secret.
    fn detail(&self) -> String {
        self.kind().to_owned()
    }
    fn read(&self, account: &str) -> Result<Option<String>, String>;
    fn write(&self, account: &str, secret: &str) -> Result<(), String>;
}

fn run(command: &str, args: &[&str], input: Option<&str>) -> Result<(bool, String, String), String> {
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| format!("could not run {command}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.unwrap_or_default().as_bytes()).map_err(|_| format!("could not write to {command}"))?;
    }
    let output = child.wait_with_output().map_err(|_| format!("could not finish {command}"))?;
    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    ))
}

/// A file name for an account: runs of unsafe characters become `_`.
fn safe_account(account: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in account.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    out
}

/// The macOS login Keychain. A locked keychain or a denied prompt is an
/// error, never "missing": treating it as missing would replace the secret.
pub struct KeychainStore {
    pub spec: StoreSpec,
}

impl SecretStore for KeychainStore {
    fn kind(&self) -> &'static str {
        "keychain"
    }

    fn detail(&self) -> String {
        "macOS Keychain".into()
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        let (ok, stdout, stderr) = run("security", &["find-generic-password", "-s", self.spec.service, "-a", account, "-w"], None)?;
        if ok {
            let value = stdout.trim();
            return Ok((!value.is_empty()).then(|| value.to_owned()));
        }
        if stderr.to_ascii_lowercase().contains("could not be found") {
            return Ok(None);
        }
        Err(format!("could not read {} from the macOS Keychain", self.spec.noun))
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        let (ok, _, _) = run("security", &["add-generic-password", "-U", "-s", self.spec.service, "-a", account, "-w", secret], None)?;
        ok.then_some(()).ok_or_else(|| format!("could not save {} to the macOS Keychain", self.spec.noun))
    }
}

/// libsecret / Secret Service through the distro's `secret-tool`.
pub struct LibsecretStore {
    pub spec: StoreSpec,
}

impl SecretStore for LibsecretStore {
    fn kind(&self) -> &'static str {
        "libsecret"
    }

    fn detail(&self) -> String {
        "libsecret / Secret Service".into()
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        // No item or no daemon: let the file fallback answer.
        let (ok, stdout, _) = run("secret-tool", &["lookup", "service", self.spec.service, "account", account], None)?;
        Ok((ok && !stdout.is_empty()).then_some(stdout))
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        let (ok, _, _) = run("secret-tool", &["store", "--label", self.spec.label, "service", self.spec.service, "account", account], Some(secret))?;
        ok.then_some(()).ok_or_else(|| format!("could not save {} to the Secret Service", self.spec.noun))
    }
}

/// Whether `secret-tool` is installed.
pub fn has_secret_tool() -> bool {
    Command::new("secret-tool").arg("--version").output().map(|output| output.status.success()).unwrap_or(false)
}

/// A mode-600 file per account: the stated fallback for a headless box.
pub struct FileStore {
    dir: PathBuf,
    noun: &'static str,
}

impl FileStore {
    pub fn new(dir: impl Into<PathBuf>, noun: &'static str) -> Self {
        Self { dir: dir.into(), noun }
    }

    fn file(&self, account: &str) -> PathBuf {
        self.dir.join(format!("{}.key", safe_account(account)))
    }
}

impl SecretStore for FileStore {
    fn kind(&self) -> &'static str {
        "file"
    }

    fn detail(&self) -> String {
        format!("mode-600 file {}", self.dir.join("<account>.key").display())
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        match std::fs::read_to_string(self.file(account)) {
            Ok(value) => {
                let value = value.trim();
                Ok((!value.is_empty()).then(|| value.to_owned()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(format!("could not read {} file", self.noun)),
        }
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|_| format!("could not create {} directory", self.noun))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        }
        let file = self.file(account);
        std::fs::write(&file, secret).map_err(|_| format!("could not write {} file", self.noun))?;
        // Set explicitly: a mode on create would not cover an existing file.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

/// Read through libsecret, save through it, and use the file store when it fails.
pub struct FallbackStore {
    primary: LibsecretStore,
    fallback: FileStore,
    using_file: AtomicBool,
}

impl FallbackStore {
    pub fn new(primary: LibsecretStore, fallback: FileStore) -> Self {
        Self { primary, fallback, using_file: AtomicBool::new(false) }
    }
}

impl SecretStore for FallbackStore {
    fn kind(&self) -> &'static str {
        "libsecret"
    }

    fn detail(&self) -> String {
        if self.using_file.load(Ordering::Relaxed) {
            format!("{} (libsecret unavailable; headless fallback)", self.fallback.detail())
        } else {
            self.primary.detail()
        }
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        if let Some(secret) = self.primary.read(account)? {
            return Ok(Some(secret));
        }
        let fallback = self.fallback.read(account)?;
        if fallback.is_some() {
            self.using_file.store(true, Ordering::Relaxed);
        }
        Ok(fallback)
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        match self.primary.write(account, secret) {
            Ok(()) => {
                self.using_file.store(false, Ordering::Relaxed);
                Ok(())
            }
            Err(_) => {
                self.fallback.write(account, secret)?;
                self.using_file.store(true, Ordering::Relaxed);
                Ok(())
            }
        }
    }
}

/// Windows DPAPI (CurrentUser) around a blob per account.
pub struct DpapiStore {
    dir: PathBuf,
    noun: &'static str,
}

impl DpapiStore {
    pub fn new(dir: impl Into<PathBuf>, noun: &'static str) -> Self {
        Self { dir: dir.into(), noun }
    }

    fn file(&self, account: &str) -> PathBuf {
        self.dir.join(format!("{}.dpapi", safe_account(account)))
    }
}

const UNPROTECT: &str = "$b=[Console]::In.ReadToEnd();$e=[Convert]::FromBase64String($b.Trim());$p=[System.Security.Cryptography.ProtectedData]::Unprotect($e,$null,[System.Security.Cryptography.DataProtectionScope]::CurrentUser);[Console]::Out.Write([Convert]::ToBase64String($p))";
const PROTECT: &str = "$b=[Console]::In.ReadToEnd();$p=[Convert]::FromBase64String($b.Trim());$e=[System.Security.Cryptography.ProtectedData]::Protect($p,$null,[System.Security.Cryptography.DataProtectionScope]::CurrentUser);[Console]::Out.Write([Convert]::ToBase64String($e))";

impl SecretStore for DpapiStore {
    fn kind(&self) -> &'static str {
        "dpapi"
    }

    fn detail(&self) -> String {
        format!("Windows DPAPI (CurrentUser) in {}", self.dir.display())
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        use base64::Engine;
        let blob = match std::fs::read_to_string(self.file(account)) {
            Ok(blob) => blob,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(format!("could not read the DPAPI-protected {}", self.noun.trim_start_matches("the "))),
        };
        if blob.trim().is_empty() {
            return Ok(None);
        }
        let (ok, stdout, _) = run("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", UNPROTECT], Some(blob.trim()))?;
        let fail = || format!("could not unprotect {} with Windows DPAPI", self.noun);
        if !ok {
            return Err(fail());
        }
        let decoded = base64::engine::general_purpose::STANDARD.decode(stdout.trim()).map_err(|_| fail())?;
        let value = String::from_utf8(decoded).map_err(|_| fail())?;
        Ok((!value.trim().is_empty()).then(|| value.trim().to_owned()))
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        use base64::Engine;
        std::fs::create_dir_all(&self.dir).map_err(|_| format!("could not create {} directory", self.noun))?;
        let input = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        let (ok, stdout, _) = run("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", PROTECT], Some(&input))?;
        if !ok || stdout.trim().is_empty() {
            return Err(format!("could not protect {} with Windows DPAPI", self.noun));
        }
        std::fs::write(self.file(account), stdout.trim()).map_err(|_| format!("could not write {} file", self.noun))
    }
}

/// An in-memory store for unit tests.
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<String, String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, account: &str) -> bool {
        self.items.lock().map(|items| items.contains_key(account)).unwrap_or(false)
    }
}

impl SecretStore for MemoryStore {
    fn kind(&self) -> &'static str {
        "memory"
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self.items.lock().map_err(|_| "the test store is poisoned".to_owned())?.get(account).cloned())
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        self.items.lock().map_err(|_| "the test store is poisoned".to_owned())?.insert(account.to_owned(), secret.to_owned());
        Ok(())
    }
}

/// The platform's store for `spec`, keeping file-backed secrets in `dir`;
/// `force_file` selects the file store (tests, headless CI).
pub fn platform_store(spec: StoreSpec, dir: PathBuf, force_file: bool) -> Box<dyn SecretStore> {
    if force_file {
        return Box::new(FileStore::new(dir, spec.noun));
    }
    if cfg!(target_os = "macos") {
        return Box::new(KeychainStore { spec });
    }
    if cfg!(target_os = "windows") {
        return Box::new(DpapiStore::new(dir, spec.noun));
    }
    let file = FileStore::new(dir, spec.noun);
    if cfg!(target_os = "linux") && has_secret_tool() {
        return Box::new(FallbackStore::new(LibsecretStore { spec }, file));
    }
    Box::new(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_store_writes_mode_600() {
        let dir = std::env::temp_dir().join(format!("autopilot-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = FileStore::new(&dir, "the test key");
        assert!(store.read("runtime-identity:rt_local").unwrap().is_none());
        store.write("runtime-identity:rt_local", "secret").unwrap();
        assert_eq!(store.read("runtime-identity:rt_local").unwrap().as_deref(), Some("secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("runtime-identity_rt_local.key")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accounts_become_safe_file_names() {
        assert_eq!(safe_account("runtime-identity:rt local/1"), "runtime-identity_rt_local_1");
        assert_eq!(safe_account("a::b"), "a_b");
        assert_eq!(safe_account("a_:b"), "a__b");
        assert_eq!(safe_account("vault-key"), "vault-key");
    }
}
