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
    /// Host disk the ciphertext occupies; `None` when it shrinks by itself as
    /// files are deleted.
    fn allocated(&self, _container: &Path) -> Option<u64> {
        None
    }
    /// Bytes in use inside the mounted volume, where the volume can tell.
    fn used(&self, _mount_point: &Path) -> Option<u64> {
        None
    }
    /// Give that space back to the host. Runs unmounted.
    async fn compact(&self, _container: &Path, _passphrase: &str) -> anyhow::Result<()> {
        Ok(())
    }
    /// Why compacting cannot happen right now, when it cannot.
    async fn compaction_blocked(&self) -> Option<&'static str> {
        None
    }
    /// The mounted volume was made in a format that cannot give space back,
    /// so it is rebuilt as a fresh one.
    fn outdated(&self, _mount_point: &Path) -> bool {
        false
    }
    /// Copy everything in one mounted volume into another.
    async fn copy_volume(&self, _from: &Path, _to: &Path) -> anyhow::Result<()> {
        bail!("this volume is never rebuilt")
    }
    /// Move the ciphertext.
    async fn rename(&self, _from: &Path, _to: &Path) -> anyhow::Result<()> {
        bail!("this volume is never rebuilt")
    }
}

/// Growth since the last compaction that makes a worker compact again.
pub const COMPACT_THRESHOLD_BYTES: u64 = 10 << 30;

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

/// macOS: an AES-256 encrypted HFS+ sparsebundle. HFS+, not APFS: `hdiutil
/// compact` gives back almost nothing from an APFS volume over 8 GB.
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
            "create", "-size", "512g", "-type", "SPARSEBUNDLE", "-fs", "JHFS+", "-encryption", "AES-256", "-stdinpass", "-volname",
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

    fn allocated(&self, container: &Path) -> Option<u64> {
        allocated_bytes(&bundle(container).join("bands"))
    }

    /// Only APFS: in a sparse image HFS+ reports the host's free space as its own.
    fn used(&self, mount_point: &Path) -> Option<u64> {
        used_bytes(mount_point).filter(|_| self.outdated(mount_point))
    }

    async fn compact(&self, container: &Path, passphrase: &str) -> anyhow::Result<()> {
        run("hdiutil", &["compact".to_owned(), "-stdinpass".to_owned(), text(&bundle(container))], Some(passphrase)).await
    }

    async fn compaction_blocked(&self) -> Option<&'static str> {
        on_battery().await.then_some("macOS does not compact a disk image on battery power")
    }

    fn outdated(&self, mount_point: &Path) -> bool {
        filesystem(mount_point).is_some_and(|name| name == "apfs")
    }

    async fn copy_volume(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
        for entry in std::fs::read_dir(from)?.filter_map(Result::ok) {
            if !VOLUME_SYSTEM_DIRS.contains(&entry.file_name().to_string_lossy().as_ref()) {
                run("ditto", &[text(&entry.path()), text(&to.join(entry.file_name()))], None).await?;
            }
        }
        Ok(())
    }

    async fn rename(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
        Ok(tokio::fs::rename(bundle(from), bundle(to)).await?)
    }
}

/// What macOS keeps at a volume's root for itself.
const VOLUME_SYSTEM_DIRS: [&str; 4] = [".fseventsd", ".Spotlight-V100", ".Trashes", ".TemporaryItems"];

#[cfg(target_os = "macos")]
fn statfs(path: &Path) -> Option<libc::statfs> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statfs(path.as_ptr(), &mut stat) } == 0).then_some(stat)
}

/// The filesystem type mounted at `path`, such as `apfs` or `hfs`.
fn filesystem(path: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let stat = statfs(path)?;
        let name = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) };
        Some(name.to_string_lossy().into_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// Bytes free for this user on the disk holding `path`.
fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let stat = statfs(path)?;
        Some(stat.f_bavail * u64::from(stat.f_bsize))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// Disk blocks the files directly in `dir` occupy.
fn allocated_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let entries = std::fs::read_dir(dir).ok()?;
        Some(entries.filter_map(Result::ok).filter_map(|entry| entry.metadata().ok()).map(|meta| meta.blocks() * 512).sum())
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// Bytes in use on the APFS volume mounted at `mount_point`. Not from
/// `statfs`: it caps free blocks at the host disk's free space.
fn used_bytes(mount_point: &Path) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        #[repr(C, packed(4))]
        struct SpaceUsed {
            length: u32,
            bytes: libc::off_t,
        }
        let path = std::ffi::CString::new(mount_point.as_os_str().as_bytes()).ok()?;
        let mut request: libc::attrlist = unsafe { std::mem::zeroed() };
        request.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        request.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_SPACEUSED;
        let mut reply = SpaceUsed { length: 0, bytes: 0 };
        let status = unsafe { libc::getattrlist(path.as_ptr(), (&raw mut request).cast(), (&raw mut reply).cast(), std::mem::size_of::<SpaceUsed>(), 0) };
        (status == 0).then_some(reply.bytes).and_then(|bytes| u64::try_from(bytes).ok())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = mount_point;
        None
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
/// The instance lock means no other worker uses this data directory, so a
/// volume found mounted was left by a worker that stopped: it is unmounted and
/// mounted again as this worker's own, unless something still holds it open.
///
/// Fails closed: an existing volume that cannot be unlocked never falls back
/// to plaintext, and `on` never falls back either. `auto` keeps an existing
/// plaintext checkout as it is, with a warning that names the opt-in.
pub async fn open_workspace(
    data_dir: &Path,
    secret_key: &str,
    mode: EncryptionMode,
    driver: Option<Arc<dyn VolumeDriver>>,
    _lock: &crate::instance_lock::InstanceLock,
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

    let mut already_mounted = volume_exists && driver.is_mounted(&mount_point);
    if already_mounted {
        match driver.unmount(&mount_point).await {
            Ok(()) => {
                log("the encrypted workspace was left mounted by a worker that stopped; this worker mounts it as its own");
                already_mounted = false;
            }
            Err(err) => log(&format!("the encrypted workspace is mounted and still in use, so it stays mounted as it is: {err:#}")),
        }
    }
    if volume_exists {
        if driver.mount(&container, &mount_point, &passphrase).await.is_err() {
            if already_mounted {
                bail!(
                    "the encrypted workspace is mounted at {}, still in use, and this worker's key does not open it; \
                     stop what is using it, or unmount it, and start again",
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
    if !already_mounted {
        if driver.outdated(&mount_point) {
            rebuild(driver.as_ref(), data_dir, &passphrase, log).await?;
        }
        compact_if_worthwhile(driver.as_ref(), data_dir, &passphrase, log).await?;
    }
    log(&format!("checkouts are encrypted at rest ({}); unlocked with this device's key", driver.kind()));
    Ok(OpenWorkspace { root: mount_point, encrypted: true, driver: Some(driver), owns_mount: !already_mounted })
}

/// Deleting files inside the volume never shrinks a sparsebundle, so a worker
/// that just mounted it compacts it once it has grown enough since the last time.
async fn compact_if_worthwhile(driver: &dyn VolumeDriver, data_dir: &Path, passphrase: &str, log: &(dyn Fn(&str) + Sync)) -> anyhow::Result<()> {
    let (container, mount_point, record) = (container_path(data_dir), mount_path(data_dir), compacted_record(data_dir));
    let Some(allocated) = driver.allocated(&container) else { return Ok(()) };
    let compacted_at = std::fs::read_to_string(&record).ok().and_then(|text| text.trim().parse::<u64>().ok()).unwrap_or(0);
    if allocated.saturating_sub(compacted_at) < COMPACT_THRESHOLD_BYTES {
        return Ok(());
    }
    if let Some(reason) = driver.compaction_blocked().await {
        log(&format!("the encrypted workspace ({} on disk) is compacted at a later start: {reason}", gib(allocated)));
        return Ok(());
    }
    if let Err(err) = driver.unmount(&mount_point).await {
        log(&format!("could not unmount the encrypted workspace to compact it: {err:#}"));
        return Ok(());
    }
    log(&format!("compacting the encrypted workspace ({} on disk)", gib(allocated)));
    let compacted = driver.compact(&container, passphrase).await;
    driver.mount(&container, &mount_point, passphrase).await?;
    match compacted {
        Ok(()) => {
            let now = driver.allocated(&container).unwrap_or(allocated);
            let _ = std::fs::write(&record, now.to_string());
            log(&format!("compacted the encrypted workspace: {} went back to the disk", gib(allocated.saturating_sub(now))));
        }
        Err(err) => log(&format!("could not compact the encrypted workspace: {err:#}")),
    }
    Ok(())
}

/// `hdiutil compact` refuses to run on battery, since losing power part way
/// could damage the image.
async fn on_battery() -> bool {
    cfg!(target_os = "macos")
        && command::run("pmset", &["-g", "batt"], CommandOptions::default()).await.is_ok_and(|output| output.contains("'Battery Power'"))
}

/// How big the ciphertext was right after it was last compacted.
fn compacted_record(data_dir: &Path) -> PathBuf {
    data_dir.join("workspace.vault.compacted")
}

/// Directories a run rebuilds when they are missing, dropped before a rebuild
/// so it copies only what cannot be fetched or rebuilt again.
const REBUILDABLE_DIRS: [&str; 2] = ["node_modules", ".pnpm-store"];

/// Remove every cache directory under `dir`: one named in [`REBUILDABLE_DIRS`]
/// or tagged with a `CACHEDIR.TAG` (Cargo's `target`, among others).
fn prune_caches(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if REBUILDABLE_DIRS.contains(&entry.file_name().to_string_lossy().as_ref()) || path.join("CACHEDIR.TAG").is_file() {
            let _ = std::fs::remove_dir_all(&path);
        } else if entry.file_name() != ".git" {
            prune_caches(&path);
        }
    }
}

/// Move an outdated volume's contents into a fresh one and swap them in; the
/// old ciphertext goes only once the new volume is mounted in its place.
async fn rebuild(driver: &dyn VolumeDriver, data_dir: &Path, passphrase: &str, log: &(dyn Fn(&str) + Sync)) -> anyhow::Result<()> {
    let (container, mount_point) = (container_path(data_dir), mount_path(data_dir));
    let (next, next_mount, old) = (data_dir.join("workspace.vault.next"), data_dir.join("workspace.next"), data_dir.join("workspace.vault.old"));
    let pruning = mount_point.clone();
    tokio::task::spawn_blocking(move || prune_caches(&pruning)).await?;
    let needed = driver.used(&mount_point).unwrap_or(0) + REBUILD_MARGIN_BYTES;
    if let Some(free) = free_bytes(data_dir).filter(|free| *free < needed) {
        log(&format!(
            "the encrypted workspace's format cannot give deleted space back; moving it to a new one needs {} free on this disk and {} is, so it waits for the next start",
            gib(needed),
            gib(free)
        ));
        return Ok(());
    }
    log(&format!("moving the encrypted workspace ({}) to a new volume that gives deleted space back", gib(needed - REBUILD_MARGIN_BYTES)));
    let copied = async {
        driver.destroy(&next).await?;
        driver.create(&next, passphrase).await?;
        driver.mount(&next, &next_mount, passphrase).await?;
        driver.copy_volume(&mount_point, &next_mount).await
    }
    .await;
    let _ = driver.unmount(&next_mount).await;
    let _ = tokio::fs::remove_dir(&next_mount).await;
    if let Err(err) = copied {
        let _ = driver.destroy(&next).await;
        log(&format!("could not move the encrypted workspace to a new volume; it stays as it is: {err:#}"));
        return Ok(());
    }
    driver.unmount(&mount_point).await?;
    driver.rename(&container, &old).await?;
    driver.rename(&next, &container).await?;
    if let Err(err) = driver.mount(&container, &mount_point, passphrase).await {
        driver.rename(&container, &next).await?;
        driver.rename(&old, &container).await?;
        driver.mount(&container, &mount_point, passphrase).await?;
        log(&format!("the new encrypted workspace would not mount; the old one stays: {err:#}"));
        return Ok(());
    }
    driver.destroy(&old).await?;
    let _ = tokio::fs::remove_file(compacted_record(data_dir)).await;
    log("moved the encrypted workspace to the new volume");
    Ok(())
}

/// Room left on the disk after a rebuild has copied the volume.
const REBUILD_MARGIN_BYTES: u64 = 2 << 30;

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30))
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
        allocated: Mutex<u64>,
        compactions: Mutex<Vec<bool>>,
        busy: Mutex<bool>,
    }

    impl FakeDriver {
        fn new(available: bool) -> Arc<Self> {
            Arc::new(Self { available, mounted: Mutex::default(), allocated: Mutex::default(), compactions: Mutex::default(), busy: Mutex::default() })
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
            if *self.busy.lock().unwrap() {
                bail!("resource busy");
            }
            self.mounted.lock().unwrap().remove(mount_point);
            Ok(())
        }
        async fn destroy(&self, container: &Path) -> anyhow::Result<()> {
            let _ = tokio::fs::remove_dir_all(container).await;
            Ok(())
        }
        fn allocated(&self, _container: &Path) -> Option<u64> {
            Some(*self.allocated.lock().unwrap())
        }
        async fn compact(&self, _container: &Path, _passphrase: &str) -> anyhow::Result<()> {
            let mounted = !self.mounted.lock().unwrap().is_empty();
            self.compactions.lock().unwrap().push(mounted);
            *self.allocated.lock().unwrap() = 0;
            Ok(())
        }
        fn outdated(&self, mount_point: &Path) -> bool {
            self.mounted.lock().unwrap().get(mount_point).is_some_and(|container| container.join("old-format").exists())
        }
        #[cfg(unix)]
        async fn copy_volume(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
            let (from, to) = (from.to_path_buf(), to.to_path_buf());
            tokio::task::spawn_blocking(move || autopilot_worker_kit::tree::copy_tree(&from, &to, &from, false)).await??;
            Ok(())
        }
        async fn rename(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
            Ok(tokio::fs::rename(from, to).await?)
        }
    }

    fn quiet(_: &str) {}

    /// `open_workspace` as a worker holding the data directory's lock calls it.
    async fn open(dir: &Path, secret_key: &str, mode: EncryptionMode, driver: Option<Arc<dyn VolumeDriver>>) -> anyhow::Result<OpenWorkspace> {
        open_workspace(dir, secret_key, mode, driver, &crate::instance_lock::InstanceLock::held_by_test(dir), &quiet).await
    }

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
        let opened = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        assert!(opened.encrypted);
        assert_eq!(opened.root, dir.path().join("workspace"));
        opened.close().await;
        let again = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver)).await.unwrap();
        assert!(again.encrypted);
    }

    #[tokio::test]
    async fn another_key_cannot_open_it_and_reset_starts_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap().close().await;
        let refused = open(dir.path(), &key(2), EncryptionMode::Auto, Some(driver.clone())).await;
        assert!(refused.err().unwrap().to_string().contains("cannot be unlocked"));
        let off = open(dir.path(), &key(2), EncryptionMode::Off, Some(driver.clone())).await;
        assert!(off.is_err(), "off never bypasses an existing volume");
        let reset = open(dir.path(), &key(2), EncryptionMode::Reset, Some(driver)).await.unwrap();
        assert!(reset.encrypted);
    }

    #[tokio::test]
    async fn auto_leaves_plaintext_alone_and_on_migrates_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scratch/planning")).unwrap();
        std::fs::write(dir.path().join("scratch/planning/note.txt"), "kept").unwrap();
        let driver = FakeDriver::new(true);
        let auto = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        assert!(!auto.encrypted);
        let on = open(dir.path(), &key(1), EncryptionMode::On, Some(driver)).await.unwrap();
        assert!(on.encrypted);
        assert_eq!(std::fs::read_to_string(on.root.join("scratch/planning/note.txt")).unwrap(), "kept");
        assert!(!dir.path().join("scratch").exists(), "the plaintext is gone");
    }

    #[tokio::test]
    async fn without_a_volume_tool_auto_is_plaintext_and_on_fails() {
        let dir = tempfile::tempdir().unwrap();
        let auto = open(dir.path(), &key(1), EncryptionMode::Auto, Some(FakeDriver::new(false))).await.unwrap();
        assert!(!auto.encrypted);
        assert!(open(dir.path(), &key(1), EncryptionMode::On, Some(FakeDriver::new(false))).await.is_err());
        assert!(!open(dir.path(), &key(1), EncryptionMode::Off, None).await.unwrap().encrypted);
    }

    #[tokio::test]
    async fn a_mount_left_by_a_stopped_worker_is_taken_over_and_compacted() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        let stopped = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        *driver.allocated.lock().unwrap() = COMPACT_THRESHOLD_BYTES;
        let next = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        assert_eq!(*driver.compactions.lock().unwrap(), vec![false], "compacted after taking the mount over");
        next.close().await;
        assert!(!driver.is_mounted(&stopped.root), "the worker that took it over unmounts it when it stops");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_real_mount_left_behind_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let driver = Arc::new(SparsebundleDriver);
        let passphrase = derive_passphrase(&key(1)).unwrap();
        driver.create(&container_path(dir.path()), &passphrase).await.unwrap();
        driver.mount(&container_path(dir.path()), &mount_path(dir.path()), &passphrase).await.unwrap();
        let opened = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        let owns = opened.owns_mount;
        opened.close().await;
        assert!(owns, "the worker mounted it again as its own");
        assert!(!driver.is_mounted(&mount_path(dir.path())), "and unmounted it when it stopped");
    }

    #[tokio::test]
    async fn a_mount_still_in_use_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        let stopped = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        *driver.busy.lock().unwrap() = true;
        *driver.allocated.lock().unwrap() = COMPACT_THRESHOLD_BYTES;
        let next = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        assert!(next.encrypted);
        assert!(driver.compactions.lock().unwrap().is_empty());
        *driver.busy.lock().unwrap() = false;
        next.close().await;
        assert!(driver.is_mounted(&stopped.root), "a mount this worker did not make stays mounted");
    }

    #[tokio::test]
    async fn a_mount_still_in_use_is_never_reset_by_a_worker_with_another_key() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        let first = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        *driver.busy.lock().unwrap() = true;
        let refused = open(dir.path(), &key(2), EncryptionMode::Reset, Some(driver.clone())).await;
        assert!(refused.err().unwrap().to_string().contains("still in use"));
        assert!(driver.exists(&container_path(dir.path())), "the volume in use is kept");
        assert!(driver.is_mounted(&first.root));
    }

    #[tokio::test]
    async fn a_volume_that_grew_past_the_threshold_is_compacted_unmounted_and_remounted() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap().close().await;

        *driver.allocated.lock().unwrap() = COMPACT_THRESHOLD_BYTES - 1;
        open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap().close().await;
        assert!(driver.compactions.lock().unwrap().is_empty(), "a little slack is left alone");

        *driver.allocated.lock().unwrap() = COMPACT_THRESHOLD_BYTES;
        let opened = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        assert_eq!(*driver.compactions.lock().unwrap(), vec![false], "compacted once, while unmounted");
        assert!(driver.is_mounted(&opened.root), "mounted again for the worker");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_sparsebundle_gives_back_deleted_space_only_when_compacted() {
        if on_battery().await {
            eprintln!("skipped: macOS does not compact a disk image on battery");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (container, mount_point, passphrase) = (dir.path().join("vault"), dir.path().join("mnt"), "pass");
        let driver = SparsebundleDriver;
        driver.create(&container, passphrase).await.unwrap();
        driver.mount(&container, &mount_point, passphrase).await.unwrap();
        std::fs::write(mount_point.join("blob"), vec![7u8; 200 << 20]).unwrap();
        std::fs::remove_file(mount_point.join("blob")).unwrap();
        driver.unmount(&mount_point).await.unwrap();
        let before = driver.allocated(&container).unwrap();
        driver.compact(&container, passphrase).await.unwrap();
        let after = driver.allocated(&container).unwrap();
        assert!(before - after >= 150 << 20, "compaction gave the deleted file's space back: {before} -> {after}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_outdated_volume_is_rebuilt_without_its_caches_and_swapped_in() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        let opened = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        let home = opened.root.join("worktrees/ws_1/home");
        std::fs::create_dir_all(home.join("target/debug")).unwrap();
        std::fs::write(home.join("target/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55").unwrap();
        std::fs::create_dir_all(home.join("web/node_modules/x")).unwrap();
        std::fs::write(home.join("main.rs"), "work").unwrap();
        opened.close().await;
        std::fs::write(container_path(dir.path()).join("old-format"), "").unwrap();

        let rebuilt = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        assert!(driver.is_mounted(&rebuilt.root));
        assert!(!driver.outdated(&rebuilt.root), "the new volume is mounted in the old one's place");
        assert!(!dir.path().join("workspace.vault.old").exists(), "the old ciphertext is gone");
        let copied = dir.path().join("workspace.next/worktrees/ws_1/home");
        assert_eq!(std::fs::read_to_string(copied.join("main.rs")).unwrap(), "work");
        assert!(!copied.join("target").exists() && !copied.join("web/node_modules").exists(), "caches are not carried over");
        assert!(copied.join("web").exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_worker_moves_an_apfs_sparsebundle_to_one_that_compacts() {
        let dir = tempfile::tempdir().unwrap();
        let container = container_path(dir.path());
        let passphrase = derive_passphrase(&key(1)).unwrap();
        let args = ["create", "-size", "512g", "-type", "SPARSEBUNDLE", "-fs", "APFS", "-encryption", "AES-256", "-stdinpass", "-volname", "old"];
        let mut args: Vec<String> = args.map(str::to_owned).to_vec();
        args.push(text(&bundle(&container)));
        run("hdiutil", &args, Some(&passphrase)).await.unwrap();
        let driver = Arc::new(SparsebundleDriver);
        driver.mount(&container, &mount_path(dir.path()), &passphrase).await.unwrap();
        std::fs::create_dir_all(mount_path(dir.path()).join("repos/r.git")).unwrap();
        std::fs::write(mount_path(dir.path()).join("repos/r.git/HEAD"), "ref: refs/heads/main").unwrap();
        std::fs::create_dir_all(mount_path(dir.path()).join("worktrees/w/home/node_modules")).unwrap();
        driver.unmount(&mount_path(dir.path())).await.unwrap();

        let opened = open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        let filesystem = filesystem(&opened.root);
        let head = std::fs::read_to_string(opened.root.join("repos/r.git/HEAD")).ok();
        let cache_kept = opened.root.join("worktrees/w/home/node_modules").exists();
        opened.close().await;
        assert_eq!(filesystem.as_deref(), Some("hfs"));
        assert_eq!(head.as_deref(), Some("ref: refs/heads/main"));
        assert!(!cache_kept);
        assert!(!bundle(&dir.path().join("workspace.vault.old")).exists() && !bundle(&dir.path().join("workspace.vault.next")).exists());
    }

    #[tokio::test]
    async fn a_revoked_devices_workspace_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(true);
        open(dir.path(), &key(1), EncryptionMode::Auto, Some(driver.clone())).await.unwrap();
        erase_workspace(dir.path(), Some(driver.clone())).await.unwrap();
        assert!(!driver.exists(&container_path(dir.path())));
    }
}
