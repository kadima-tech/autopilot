//! Worker workspaces encrypted at rest.
//!
//! Everything a worker checks out (bare repository caches, worktrees, run
//! artifacts, delivered credentials, scratch turns) lives under one
//! encrypted volume in the worker's data directory:
//!
//! ```text
//! <dataDir>/workspace.vault   the ciphertext at rest (macOS: an AES-256 sparsebundle; Linux: gocryptfs)
//! <dataDir>/workspace         where it is mounted while the worker runs
//! ```
//!
//! The volume passphrase is derived (HKDF-SHA256) from the runtime's own
//! X25519 device key, the key the control plane approves and revokes. There
//! is no second key store: an approved worker unlocks transparently at
//! start, and a machine without that key reads nothing.
//!
//! Losing the device key loses the data: a checkout is a cache of the forge
//! or control plane. `AUTOPILOT_WORKSPACE_ENCRYPTION=reset` deletes an
//! unreadable volume, creates a fresh one for the new key, and the worker
//! re-clones; unpushed work on that machine is lost. When the control plane
//! refuses this runtime, [`revoke`] unmounts and deletes the volume. See
//! docs/worker-encryption.md.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail};
use async_trait::async_trait;
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::git::git;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hkdf::Hkdf;
use sha2::Sha256;

use crate::state::Shared;

pub const WORKSPACE_KEY_INFO: &str = "autopilot.workspace.at-rest.v1";

/// The directories a checkout keeps under the data directory; migrated into the volume.
pub const WORKSPACE_DIRS: [&str; 3] = ["repos", "worktrees", "scratch"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionMode {
    /// Encrypt a fresh data directory; leave an existing plaintext one alone, with a warning.
    Auto,
    /// Encrypt always; move an existing plaintext checkout into the volume.
    On,
    /// Plaintext, the explicit opt-out. An existing volume is never silently bypassed.
    Off,
    /// Delete an unreadable volume (lost key) and start a fresh one.
    Reset,
}

/// `AUTOPILOT_WORKSPACE_ENCRYPTION`, `auto` when unset.
pub fn encryption_mode(value: Option<&str>) -> anyhow::Result<EncryptionMode> {
    let value = value.map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty()).unwrap_or_else(|| "auto".into());
    Ok(match value.as_str() {
        "auto" => EncryptionMode::Auto,
        "on" => EncryptionMode::On,
        "off" => EncryptionMode::Off,
        "reset" => EncryptionMode::Reset,
        other => bail!("unknown AUTOPILOT_WORKSPACE_ENCRYPTION={other}; use auto, on, off or reset"),
    })
}

/// The volume passphrase for a device key (raw X25519 secret, base64url).
pub fn derive_passphrase(secret_key: &str) -> anyhow::Result<String> {
    if secret_key.is_empty() {
        bail!("no device key to derive the workspace key from");
    }
    let ikm = URL_SAFE_NO_PAD.decode(secret_key.trim_end_matches('=')).map_err(|_| anyhow!("the device key is not base64url"))?;
    let mut okm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&[]), &ikm).expand(WORKSPACE_KEY_INFO.as_bytes(), &mut okm).map_err(|_| anyhow!("could not derive the workspace key"))?;
    Ok(URL_SAFE_NO_PAD.encode(okm))
}

/// One encrypted-volume implementation. The passphrase is only ever passed on stdin.
#[async_trait]
pub trait VolumeDriver: Send + Sync {
    fn kind(&self) -> &'static str;
    async fn available(&self) -> bool;
    /// Ciphertext at `container` already exists.
    fn exists(&self, container: &Path) -> bool;
    async fn create(&self, container: &Path, passphrase: &str) -> anyhow::Result<()>;
    /// Fails when the passphrase is wrong.
    async fn mount(&self, container: &Path, mount_point: &Path, passphrase: &str) -> anyhow::Result<()>;
    /// Something is mounted at `mount_point` already.
    fn is_mounted(&self, mount_point: &Path) -> bool;
    async fn unmount(&self, mount_point: &Path) -> anyhow::Result<()>;
    /// Delete the ciphertext.
    async fn destroy(&self, container: &Path) -> anyhow::Result<()>;
}

async fn run<S: AsRef<str>>(binary: &str, args: &[S], stdin: Option<&str>) -> anyhow::Result<()> {
    command::run(binary, args, CommandOptions { stdin: stdin.map(str::as_bytes), ..Default::default() }).await?;
    Ok(())
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

/// A mount point sits on another device than the directory it is in.
fn mounted_at(mount_point: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(parent) = mount_point.parent() else { return false };
        match (std::fs::metadata(mount_point), std::fs::metadata(parent)) {
            (Ok(point), Ok(parent)) => point.dev() != parent.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = mount_point;
        false
    }
}

/// macOS: an AES-256 encrypted APFS sparsebundle.
pub struct SparsebundleDriver;

fn bundle(container: &Path) -> PathBuf {
    PathBuf::from(format!("{}.sparsebundle", container.display()))
}

#[async_trait]
impl VolumeDriver for SparsebundleDriver {
    fn kind(&self) -> &'static str {
        "sparsebundle"
    }

    async fn available(&self) -> bool {
        run("hdiutil", &["help"], None).await.is_ok()
    }

    fn exists(&self, container: &Path) -> bool {
        bundle(container).exists()
    }

    async fn create(&self, container: &Path, passphrase: &str) -> anyhow::Result<()> {
        let args = [
            "create", "-size", "512g", "-type", "SPARSEBUNDLE", "-fs", "APFS", "-encryption", "AES-256", "-stdinpass", "-volname",
            "autopilot-workspace", "-nospotlight",
        ];
        let mut args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        args.push(text(&bundle(container)));
        run("hdiutil", &args, Some(passphrase)).await
    }

    async fn mount(&self, container: &Path, mount_point: &Path, passphrase: &str) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(mount_point).await?;
        let args = ["attach", "-stdinpass", "-nobrowse", "-noautoopen", "-mountpoint", &text(mount_point), &text(&bundle(container))].map(str::to_owned);
        run("hdiutil", &args, Some(passphrase)).await
    }

    fn is_mounted(&self, mount_point: &Path) -> bool {
        mounted_at(mount_point)
    }

    async fn unmount(&self, mount_point: &Path) -> anyhow::Result<()> {
        run("hdiutil", &["detach".to_owned(), "-force".to_owned(), text(mount_point)], None).await
    }

    async fn destroy(&self, container: &Path) -> anyhow::Result<()> {
        autopilot_worker_kit::homes::remove_path(&bundle(container)).await;
        Ok(())
    }
}

/// Linux: a gocryptfs (FUSE) directory.
pub struct GocryptfsDriver;

#[async_trait]
impl VolumeDriver for GocryptfsDriver {
    fn kind(&self) -> &'static str {
        "gocryptfs"
    }

    async fn available(&self) -> bool {
        run("gocryptfs", &["--version"], None).await.is_ok()
    }

    fn exists(&self, container: &Path) -> bool {
        container.join("gocryptfs.conf").exists()
    }

    async fn create(&self, container: &Path, passphrase: &str) -> anyhow::Result<()> {
        private_dir(container).await?;
        run("gocryptfs", &["-init".to_owned(), "-q".to_owned(), text(container)], Some(passphrase)).await
    }

    async fn mount(&self, container: &Path, mount_point: &Path, passphrase: &str) -> anyhow::Result<()> {
        private_dir(mount_point).await?;
        run("gocryptfs", &["-q".to_owned(), text(container), text(mount_point)], Some(passphrase)).await
    }

    fn is_mounted(&self, mount_point: &Path) -> bool {
        mounted_at(mount_point)
    }

    async fn unmount(&self, mount_point: &Path) -> anyhow::Result<()> {
        let args = ["-u".to_owned(), text(mount_point)];
        if run("fusermount", &args, None).await.is_ok() {
            return Ok(());
        }
        run("fusermount3", &args, None).await
    }

    async fn destroy(&self, container: &Path) -> anyhow::Result<()> {
        autopilot_worker_kit::homes::remove_path(container).await;
        Ok(())
    }
}

async fn private_dir(dir: &Path) -> std::io::Result<()> {
    tokio::fs::create_dir_all(dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await?;
    }
    Ok(())
}

/// The platform's volume driver, `None` where there is none.
pub fn platform_driver() -> Option<Arc<dyn VolumeDriver>> {
    match std::env::consts::OS {
        "macos" => Some(Arc::new(SparsebundleDriver)),
        "linux" => Some(Arc::new(GocryptfsDriver)),
        _ => None,
    }
}

/// The directory a worker keeps its checkouts under.
pub struct OpenWorkspace {
    pub root: PathBuf,
    pub encrypted: bool,
    driver: Option<Arc<dyn VolumeDriver>>,
    /// This worker mounted the volume, so stopping unmounts it. A mount found
    /// already in place may belong to a worker still running on it.
    owns_mount: bool,
}

impl OpenWorkspace {
    /// Unmount a volume this worker mounted; the ciphertext stays.
    pub async fn close(&self) {
        if let (true, true, Some(driver)) = (self.encrypted, self.owns_mount, self.driver.as_ref()) {
            let _ = driver.unmount(&self.root).await;
        }
    }
}

fn container_path(data_dir: &Path) -> PathBuf {
    data_dir.join("workspace.vault")
}

fn mount_path(data_dir: &Path) -> PathBuf {
    data_dir.join("workspace")
}

fn has_plaintext_checkouts(data_dir: &Path) -> bool {
    WORKSPACE_DIRS.iter().any(|name| std::fs::read_dir(data_dir.join(name)).is_ok_and(|mut entries| entries.next().is_some()))
}

/// Move the plaintext checkouts into the volume and repair the worktree
/// links the move broke; the plaintext goes only after both.
pub async fn migrate_into_volume(data_dir: &Path, root: &Path) -> anyhow::Result<()> {
    for name in WORKSPACE_DIRS {
        let from = data_dir.join(name);
        if !from.exists() {
            continue;
        }
        let to = root.join(name);
        #[cfg(unix)]
        tokio::task::spawn_blocking(move || autopilot_worker_kit::tree::copy_tree(&from, &to, &from, false)).await??;
        #[cfg(not(unix))]
        let _ = (from, to);
    }
    let worktrees = root.join("worktrees");
    let homes: Vec<String> = std::fs::read_dir(&worktrees)
        .map(|entries| entries.filter_map(Result::ok).map(|entry| entry.path().join("home")).filter(|home| home.exists()).map(|home| text(&home)).collect())
        .unwrap_or_default();
    let repos = root.join("repos");
    for repo in std::fs::read_dir(&repos).into_iter().flatten().filter_map(Result::ok).map(|entry| entry.path()) {
        if repo.extension().is_some_and(|ext| ext == "git") {
            let mut args = vec!["worktree".to_owned(), "repair".to_owned()];
            args.extend(homes.iter().cloned());
            let _ = git(&repo, &args).await;
        }
    }
    for name in WORKSPACE_DIRS {
        autopilot_worker_kit::homes::remove_path(&data_dir.join(name)).await;
    }
    Ok(())
}

/// Unlock (creating or migrating when needed) the encrypted workspace.
///
/// Fails closed: an existing volume that cannot be unlocked never falls back
/// to plaintext, and `on` never falls back either. `auto` keeps an existing
/// plaintext checkout as it is, with a warning that names the opt-in.
pub async fn open_workspace(
    data_dir: &Path,
    secret_key: &str,
    mode: EncryptionMode,
    driver: Option<Arc<dyn VolumeDriver>>,
    log: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<OpenWorkspace> {
    let plain = || OpenWorkspace { root: data_dir.to_path_buf(), encrypted: false, driver: None, owns_mount: false };
    let container = container_path(data_dir);
    let volume_exists = driver.as_ref().is_some_and(|driver| driver.exists(&container));

    if mode == EncryptionMode::Off {
        if volume_exists {
            bail!(
                "an encrypted workspace exists in {}; AUTOPILOT_WORKSPACE_ENCRYPTION=off will not bypass it. Remove it deliberately to go back to plaintext.",
                data_dir.display()
            );
        }
        log("workspace encryption is off: checkouts are stored unencrypted");
        return Ok(plain());
    }

    let legacy = !volume_exists && has_plaintext_checkouts(data_dir);
    if mode == EncryptionMode::Auto && legacy {
        log("this worker has unencrypted checkouts; set AUTOPILOT_WORKSPACE_ENCRYPTION=on to migrate them into an encrypted workspace");
        return Ok(plain());
    }
    let available = match driver.as_ref() {
        Some(driver) => driver.available().await,
        None => false,
    };
    let Some(driver) = driver.filter(|_| available) else {
        if mode == EncryptionMode::Auto && !volume_exists {
            let platform = autopilot_contracts::computers::process_platform(std::env::consts::OS);
            log(&autopilot_contracts::computers::platform_limit_reason(&platform, "workspace-encryption")
                .unwrap_or_else(|| "no encrypted-volume tool is available (macOS: hdiutil; Linux: gocryptfs); checkouts are stored unencrypted".into()));
            return Ok(plain());
        }
        bail!("an encrypted workspace needs hdiutil (macOS) or gocryptfs (Linux); install it or set AUTOPILOT_WORKSPACE_ENCRYPTION=off");
    };

    let passphrase = derive_passphrase(secret_key)?;
    let mount_point = mount_path(data_dir);
    tokio::fs::create_dir_all(data_dir).await?;

    let already_mounted = volume_exists && driver.is_mounted(&mount_point);
    if volume_exists {
        if driver.mount(&container, &mount_point, &passphrase).await.is_err() {
            if already_mounted {
                bail!(
                    "the encrypted workspace is already mounted at {} and this worker's key does not open it; \
                     stop the worker using it, or unmount it, and start again",
                    mount_point.display()
                );
            }
            if mode != EncryptionMode::Reset {
                bail!(
                    "the encrypted workspace cannot be unlocked with this device's key (the key was lost or replaced); the data is unrecoverable. \
                     Start with AUTOPILOT_WORKSPACE_ENCRYPTION=reset to delete it and re-clone; unpushed work on this machine is lost."
                );
            }
            log("resetting the encrypted workspace: its data is deleted and re-cloned");
            driver.destroy(&container).await?;
            driver.create(&container, &passphrase).await?;
            driver.mount(&container, &mount_point, &passphrase).await?;
        }
    } else {
        driver.create(&container, &passphrase).await?;
        driver.mount(&container, &mount_point, &passphrase).await?;
        if legacy {
            log("migrating unencrypted checkouts into the encrypted workspace");
            migrate_into_volume(data_dir, &mount_point).await?;
        }
    }
    if already_mounted {
        log("the encrypted workspace was already mounted; this worker leaves it mounted when it stops");
    }
    log(&format!("checkouts are encrypted at rest ({}); unlocked with this device's key", driver.kind()));
    Ok(OpenWorkspace { root: mount_point, encrypted: true, driver: Some(driver), owns_mount: !already_mounted })
}

/// Revocation: unmount and delete the volume so the ciphertext is gone from this machine.
pub async fn erase_workspace(data_dir: &Path, driver: Option<Arc<dyn VolumeDriver>>) -> anyhow::Result<()> {
    let Some(driver) = driver else { return Ok(()) };
    let _ = driver.unmount(&mount_path(data_dir)).await;
    driver.destroy(&container_path(data_dir)).await
}

/// A refused (revoked) device loses its checkouts: the encrypted workspace
/// is unmounted and deleted.
pub async fn revoke(shared: Arc<Shared>) {
    let encrypted = shared.workspace.lock().unwrap_or_else(|p| p.into_inner()).take().is_some_and(|workspace| workspace.encrypted);
    if !encrypted {
        return;
    }
    match erase_workspace(&shared.config.data_dir, platform_driver()).await {
        Ok(()) => shared.log("this runtime was revoked: its encrypted workspace was deleted"),
        Err(err) => shared.log(&format!("could not delete the encrypted workspace: {err:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn key(byte: u8) -> String {
        URL_SAFE_NO_PAD.encode([byte; 32])
    }

    /// A directory-backed driver: "ciphertext" holds the passphrase check and
    /// a mount is a record. A wrong passphrase cannot mount; destroy removes it.
    struct FakeDriver {
        available: bool,
        mounted: Mutex<HashMap<PathBuf, PathBuf>>,
    }

    impl FakeDriver {
        fn new(available: bool) -> Arc<Self> {
            Arc::new(Self { available, mounted: Mutex::default() })
        }
    }

    #[async_trait]
    impl VolumeDriver for FakeDriver {
        fn kind(&self) -> &'static str {
            "fake"
        }
        async fn available(&self) -> bool {
            self.available
        }
        fn exists(&self, container: &Path) -> bool {
            container.join("check").exists()
        }
        async fn create(&self, container: &Path, passphrase: &str) -> anyhow::Result<()> {
            tokio::fs::create_dir_all(container.join("data")).await?;
            tokio::fs::write(container.join("check"), passphrase).await?;
            Ok(())
        }
        async fn mount(&self, container: &Path, mount_point: &Path, passphrase: &str) -> anyhow::Result<()> {
            if tokio::fs::read_to_string(container.join("check")).await? != passphrase {
                bail!("wrong key");
            }
            tokio::fs::create_dir_all(mount_point).await?;
            self.mounted.lock().unwrap().insert(mount_point.to_path_buf(), container.to_path_buf());
            Ok(())
        }
        fn is_mounted(&self, mount_point: &Path) -> bool {
            self.mounted.lock().unwrap().contains_key(mount_point)
        }
        async fn unmount(&self, mount_point: &Path) -> anyhow::Result<()> {
            self.mounted.lock().unwrap().remove(mount_point);
            Ok(())
        }
        async fn destroy(&self, container: &Path) -> anyhow::Result<()> {
            let _ = tokio::fs::remove_dir_all(container).await;
            Ok(())
        }
    }

    fn quiet(_: &str) {}

    #[test]
    fn the_key_derives_from_the_device_key_deterministically() {
        assert_eq!(derive_passphrase(&key(1)).unwrap(), derive_passphrase(&key(1)).unwrap());
        assert_ne!(derive_passphrase(&key(1)).unwrap(), derive_passphrase(&key(2)).unwrap());
        // The value the TypeScript worker derived, so its volumes still unlock.
        assert_eq!(derive_passphrase(&key(1)).unwrap(), "9R9lE_2cBWHYChC26kJ4twOWpjkUKTMqoKomKznhpeQ");
        assert!(derive_passphrase("").is_err());
    }

    #[test]
    fn the_mode_comes_from_the_environment() {
        assert_eq!(encryption_mode(None).unwrap(), EncryptionMode::Auto);
        assert_eq!(encryption_mode(Some(" ON ")).unwrap(), EncryptionMode::On);
        assert!(encryption_mode(Some("maybe")).is_err());
    }

    #[tokio::test]
    async fn a_fresh_worker_is_encrypted_and_reopens_with_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        let opened = open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone()), &quiet).await.unwrap();
        assert!(opened.encrypted);
        assert_eq!(opened.root, dir.path().join("workspace"));
        opened.close().await;
        let again = open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver), &quiet).await.unwrap();
        assert!(again.encrypted);
    }

    #[tokio::test]
    async fn another_key_cannot_open_it_and_reset_starts_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone()), &quiet).await.unwrap().close().await;
        let refused = open_workspace(dir.path(), &key(2), EncryptionMode::Auto, Some(driver.clone()), &quiet).await;
        assert!(refused.err().unwrap().to_string().contains("cannot be unlocked"));
        let off = open_workspace(dir.path(), &key(2), EncryptionMode::Off, Some(driver.clone()), &quiet).await;
        assert!(off.is_err(), "off never bypasses an existing volume");
        let reset = open_workspace(dir.path(), &key(2), EncryptionMode::Reset, Some(driver), &quiet).await.unwrap();
        assert!(reset.encrypted);
    }

    #[tokio::test]
    async fn auto_leaves_plaintext_alone_and_on_migrates_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scratch/planning")).unwrap();
        std::fs::write(dir.path().join("scratch/planning/note.txt"), "kept").unwrap();
        let driver = FakeDriver::new(true);
        let auto = open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone()), &quiet).await.unwrap();
        assert!(!auto.encrypted);
        let on = open_workspace(dir.path(), &key(1), EncryptionMode::On, Some(driver), &quiet).await.unwrap();
        assert!(on.encrypted);
        assert_eq!(std::fs::read_to_string(on.root.join("scratch/planning/note.txt")).unwrap(), "kept");
        assert!(!dir.path().join("scratch").exists(), "the plaintext is gone");
    }

    #[tokio::test]
    async fn without_a_volume_tool_auto_is_plaintext_and_on_fails() {
        let dir = tempfile::tempdir().unwrap();
        let auto = open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(FakeDriver::new(false)), &quiet).await.unwrap();
        assert!(!auto.encrypted);
        assert!(open_workspace(dir.path(), &key(1), EncryptionMode::On, Some(FakeDriver::new(false)), &quiet).await.is_err());
        assert!(!open_workspace(dir.path(), &key(1), EncryptionMode::Off, None, &quiet).await.unwrap().encrypted);
    }

    #[tokio::test]
    async fn a_worker_that_found_the_volume_mounted_leaves_it_mounted() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        let first = open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone()), &quiet).await.unwrap();
        let second = open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone()), &quiet).await.unwrap();
        assert!(second.encrypted);
        second.close().await;
        assert!(driver.is_mounted(&first.root), "the first worker's workspace is still mounted");
        first.close().await;
        assert!(!driver.is_mounted(&first.root), "the worker that mounted it unmounts it");
    }

    #[tokio::test]
    async fn a_mounted_volume_is_never_reset_by_a_worker_with_another_key() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        let first = open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone()), &quiet).await.unwrap();
        let refused = open_workspace(dir.path(), &key(2), EncryptionMode::Reset, Some(driver.clone()), &quiet).await;
        assert!(refused.err().unwrap().to_string().contains("already mounted"));
        assert!(driver.exists(&container_path(dir.path())), "the volume in use is kept");
        assert!(driver.is_mounted(&first.root));
    }

    #[tokio::test]
    async fn a_revoked_devices_workspace_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        open_workspace(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone()), &quiet).await.unwrap();
        erase_workspace(dir.path(), Some(driver.clone())).await.unwrap();
        assert!(!driver.exists(&container_path(dir.path())));
    }
}
