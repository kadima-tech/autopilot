//! What runs inside a machine: its first process, and the agent that answers the host.

use std::collections::HashSet;
use std::ffi::CString;
use std::io::{Error, Read, Result};
use std::os::unix::fs::{symlink, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use autopilot_reach::files::take;
use autopilot_reach::frames::{hear, send, Frame};
use autopilot_worker_kit::env::Env;
use serde::{Deserialize, Serialize};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch};
use tokio_vsock::VsockStream;

use super::network;
use super::vsock::{answer, open, Door};

pub const FIRST: &str = "microvm-init";
pub const AGENT: &str = "microvm-agent";

const FOLDER: &str = "/opt/autopilot";
/// The worker of the host, as of the last start.
pub const WORKER: &str = "/opt/autopilot/autopilot-worker";
/// What the machine keeps running. It holds a secret, so only root may read it.
pub const SERVICE: &str = "/opt/autopilot/service.json";
/// What the image sets for every command.
pub const SETTINGS: &str = "/opt/autopilot/env.json";

const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const HOSTS: &str = "127.0.0.1 localhost\n::1 localhost ip6-localhost ip6-loopback\n";
const HOSTNAME: &str = "autopilot-device";
const AGAIN: Duration = Duration::from_millis(100);
const RESTART: Duration = Duration::from_secs(1);
const SERVICE_ENDS: Duration = Duration::from_secs(20);
const REST_ENDS: Duration = Duration::from_millis(500);

#[derive(Serialize, Deserialize)]
pub struct Service {
    pub user: String,
    pub home: String,
    pub words: Vec<String>,
    pub env: Vec<(String, String)>,
    /// A name that leads to the machine itself.
    pub alias: Option<String>,
}

/// Process 1: starts the agent, and takes in what others leave behind. The machine ends with the agent.
pub fn first() -> i32 {
    match std::process::Command::new("/init").arg(AGENT).spawn() {
        Ok(agent) => loop {
            // SAFETY: waits for any child and wants no status.
            let ended = unsafe { libc::waitpid(-1, std::ptr::null_mut(), 0) };
            if ended == agent.id() as i32 || (ended < 0 && Error::last_os_error().raw_os_error() == Some(libc::ECHILD)) {
                break;
            }
        },
        Err(err) => eprintln!("could not start the agent: {err}"),
    }
    off()
}

fn off() -> i32 {
    // SAFETY: neither takes a pointer; the second returns only when it failed.
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_AUTOBOOT);
    }
    eprintln!("could not turn off: {}", Error::last_os_error());
    1
}

fn mount(what: &str, at: &str, kind: &str, flags: libc::c_ulong, options: &str) -> Result<()> {
    let [what, target, kind, options] = [what, at, kind, options].map(|text| CString::new(text).unwrap_or_default());
    // SAFETY: four strings that live until the call returns.
    match unsafe { libc::mount(what.as_ptr(), target.as_ptr(), kind.as_ptr(), flags, options.as_ptr().cast()) } {
        0 => Ok(()),
        _ => Err(Error::new(Error::last_os_error().kind(), format!("could not mount {at}: {}", Error::last_os_error()))),
    }
}

/// Makes the disk the root of everything, with this worker and what a Linux system expects in it.
fn furnish() -> Result<()> {
    mount("dev", "/dev", "devtmpfs", 0, "")?;
    mount("/dev/vda", "/disk", "ext4", libc::MS_NOATIME, "")?;
    std::fs::create_dir_all(format!("/disk{FOLDER}"))?;
    let new = format!("/disk{WORKER}.new");
    std::fs::copy("/init", &new)?;
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
    std::fs::rename(new, format!("/disk{WORKER}"))?;
    let hidden = libc::MS_NOSUID | libc::MS_NODEV;
    for (kind, at, flags, options) in [
        ("proc", "/proc", hidden | libc::MS_NOEXEC, ""),
        ("sysfs", "/sys", hidden | libc::MS_NOEXEC, ""),
        ("cgroup2", "/sys/fs/cgroup", hidden | libc::MS_NOEXEC, ""),
        ("devtmpfs", "/dev", libc::MS_NOSUID, ""),
        ("devpts", "/dev/pts", libc::MS_NOSUID | libc::MS_NOEXEC, "gid=5,mode=620,ptmxmode=666"),
        ("tmpfs", "/dev/shm", hidden, "mode=1777,size=1g"),
        ("tmpfs", "/run", hidden, "mode=755"),
    ] {
        let at = format!("/disk{at}");
        std::fs::create_dir_all(&at)?;
        mount(kind, &at, kind, flags, options)?;
    }
    for (name, to) in [("fd", "/proc/self/fd"), ("stdin", "/proc/self/fd/0"), ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2")] {
        let _ = symlink(to, format!("/disk/dev/{name}"));
    }
    std::env::set_current_dir("/disk")?;
    mount(".", "/", "", libc::MS_MOVE, "")?;
    std::os::unix::fs::chroot(".")?;
    std::env::set_current_dir("/")?;
    std::fs::create_dir_all("/etc")?;
    std::fs::write("/etc/hostname", format!("{HOSTNAME}\n"))?;
    std::fs::write("/proc/sys/kernel/hostname", HOSTNAME)?;
    // As in a container, any user may take any port.
    std::fs::write("/proc/sys/net/ipv4/ip_unprivileged_port_start", "0")?;
    let _ = std::fs::remove_file("/etc/resolv.conf");
    std::fs::write("/etc/resolv.conf", format!("nameserver {}\n", network::NAMES))?;
    name(None)
}

fn name(alias: Option<&str>) -> Result<()> {
    let own = format!("{} {HOSTNAME}\n", network::ADDRESS);
    let alias = alias.map(|alias| format!("127.0.0.1 {alias}\n")).unwrap_or_default();
    std::fs::write("/etc/hosts", format!("{HOSTS}{own}{alias}"))
}

/// What a command of this user finds set.
fn env(home: &str) -> Env {
    let set = std::fs::read(SETTINGS).ok().and_then(|bytes| serde_json::from_slice::<Vec<(String, String)>>(&bytes).ok());
    let own = [("PATH", PATH), ("LANG", "C.UTF-8")].map(|(name, value)| (name.to_owned(), value.to_owned()));
    own.into_iter().chain(set.unwrap_or_default()).chain([("HOME".to_owned(), home.to_owned())]).collect()
}

pub async fn agent() -> i32 {
    match serve().await {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("the virtual machine cannot start: {err}");
            1
        }
    }
}

async fn serve() -> Result<()> {
    furnish()?;
    let (offer, host) = watch::channel(None);
    tokio::spawn(network::pass_on(network::devices()?, host));
    let (stop, stopping) = oneshot::channel();
    let service = tokio::spawn(keep_service(stopping));
    let [reach, network, layers, end] = [open(Door::Reach)?, open(Door::Network)?, open(Door::Layer)?, open(Door::Off)?];
    loop {
        tokio::select! {
            Ok((stream, _)) = reach.accept() => drop(tokio::spawn(commands(stream))),
            Ok((stream, _)) = network.accept() => drop(offer.send(Some(answer(stream).0))),
            Ok((stream, _)) = layers.accept() => drop(tokio::spawn(layer(stream))),
            Ok(_) = end.accept() => break,
        }
    }
    let _ = stop.send(());
    let _ = service.await;
    end_everything().await;
    Ok(())
}

async fn commands(stream: VsockStream) {
    let (link, mut streams) = answer(stream);
    while let Some(mut stream) = streams.recv().await {
        let end = link.end.clone();
        tokio::spawn(async move {
            let answered = async {
                let ask = hear(&mut stream).await?;
                crate::reach::answer_here(stream, ask, async { env("/root") }).await
            };
            tokio::select! {
                () = end.wait() => {}
                _ = answered => {}
            }
        });
    }
}

/// Runs the service once there is one, and again when it ends.
async fn keep_service(mut stopping: oneshot::Receiver<()>) {
    loop {
        let wait = match std::fs::read(SERVICE).ok().and_then(|bytes| serde_json::from_slice::<Service>(&bytes).ok()) {
            None => AGAIN,
            Some(service) => {
                match start(&service) {
                    Ok(mut child) => tokio::select! {
                        _ = child.wait() => {}
                        _ = &mut stopping => return end(child).await,
                    },
                    Err(err) => eprintln!("could not start {}: {err}", service.words.join(" ")),
                }
                RESTART
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = &mut stopping => return,
        }
    }
}

fn start(service: &Service) -> Result<Child> {
    name(service.alias.as_deref())?;
    let mut command = Command::new("setpriv");
    command.args([format!("--reuid={0}", service.user), format!("--regid={0}", service.user), "--init-groups".into()]).args(&service.words);
    command.env_clear().envs(env(&service.home)).env("USER", &service.user).envs(service.env.iter().cloned());
    command.current_dir(&service.home).stdin(std::process::Stdio::null()).spawn()
}

async fn end(mut child: Child) {
    if let Some(pid) = child.id() {
        signal(pid as i32, libc::SIGTERM);
        let _ = tokio::time::timeout(SERVICE_ENDS, child.wait()).await;
    }
}

fn signal(pid: i32, signal: i32) {
    // SAFETY: plain signal delivery.
    unsafe {
        libc::kill(pid, signal);
    }
}

/// Everybody but process 1 and this one.
const EVERYBODY: i32 = -1;

async fn end_everything() {
    signal(EVERYBODY, libc::SIGTERM);
    tokio::time::sleep(REST_ENDS).await;
    signal(EVERYBODY, libc::SIGKILL);
    // SAFETY: it takes nothing and gives nothing.
    unsafe { libc::sync() };
    let _ = mount("", "/", "", libc::MS_REMOUNT | libc::MS_RDONLY, "");
}

async fn layer(mut stream: VsockStream) {
    let laid = take(&mut stream, |archive| lay(archive, Path::new("/"))).await;
    let _ = send(&mut stream, &laid.map_or_else(|err| Frame::Problem(err.to_string()), |()| Frame::Finished)).await;
}

const REMOVED: &str = ".wh.";
/// Everything that earlier layers have in this folder is gone.
const ALL_REMOVED: &str = ".wh..wh..opq";

/// Puts a layer of a container image over what is there.
fn lay(archive: impl Read, root: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(archive);
    archive.set_preserve_permissions(true);
    archive.set_preserve_ownerships(true);
    archive.set_overwrite(true);
    let mut new: HashSet<PathBuf> = HashSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path: PathBuf = entry.path()?.components().filter(|part| !matches!(part, Component::CurDir | Component::RootDir)).collect();
        if path.components().any(|part| !matches!(part, Component::Normal(_))) {
            return Err(Error::other(format!("the image has a file outside of itself: {}", path.display())));
        }
        let (Some(name), Some(folder)) = (path.file_name().and_then(|name| name.to_str()), path.parent()) else { continue };
        if name == ALL_REMOVED {
            for old in std::fs::read_dir(root.join(folder)).into_iter().flatten().flatten() {
                if !new.contains(&folder.join(old.file_name())) {
                    remove(&old.path())?;
                }
            }
            continue;
        }
        if let Some(removed) = name.strip_prefix(REMOVED) {
            remove(&root.join(folder).join(removed))?;
            continue;
        }
        let kind = entry.header().entry_type();
        let mounted = ["dev", "proc", "sys"].iter().any(|mounted| path.starts_with(mounted));
        if mounted || kind.is_character_special() || kind.is_block_special() || kind.is_fifo() {
            continue;
        }
        if !kind.is_dir() && root.join(&path).symlink_metadata().is_ok_and(|there| there.is_dir()) {
            remove(&root.join(&path))?;
        }
        entry.unpack_in(root)?;
        new.extend(path.ancestors().map(Path::to_owned));
    }
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    let gone = match path.symlink_metadata() {
        Ok(there) if there.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(err) => Err(err),
    };
    gone.or_else(|err| if err.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(err) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(entries: &[(&str, Option<&str>)]) -> Vec<u8> {
        let mut archive = tar::Builder::new(Vec::new());
        for (path, content) in entries {
            let mut header = tar::Header::new_ustar();
            header.set_mode(if content.is_some() { 0o644 } else { 0o755 });
            header.set_entry_type(if content.is_some() { tar::EntryType::Regular } else { tar::EntryType::Directory });
            header.set_size(content.unwrap_or_default().len() as u64);
            // SAFETY: neither takes an argument nor can fail.
            let (user, group) = unsafe { (libc::getuid(), libc::getgid()) };
            header.set_uid(user.into());
            header.set_gid(group.into());
            archive.append_data(&mut header, path, content.unwrap_or_default().as_bytes()).unwrap();
        }
        archive.into_inner().unwrap()
    }

    #[test]
    fn a_layer_adds_replaces_and_removes() {
        let dir = tempfile::tempdir().unwrap();
        let has = |path: &str| dir.path().join(path).symlink_metadata().is_ok();
        let first = [("etc", None), ("etc/a", Some("1")), ("etc/b", Some("1")), ("opt/x/old", Some("1")), ("opt/y/z", Some("1")), ("dev/null", Some("x"))];
        lay(packed(&first).as_slice(), dir.path()).unwrap();
        assert!(has("etc/a") && has("opt/x/old") && !has("dev/null"), "the devices are the machine's own");
        let second = [("etc/.wh.a", Some("")), ("etc/b", Some("2")), ("opt/x/new", Some("2")), ("opt/x/.wh..wh..opq", Some("")), ("opt/y", Some("a file now")), ("etc/.wh.never", Some(""))];
        lay(packed(&second).as_slice(), dir.path()).unwrap();
        assert!(!has("etc/a") && !has("opt/x/old") && has("opt/x/new") && !has("etc/.wh.a") && !has("opt/x/.wh..wh..opq"));
        assert_eq!(std::fs::read_to_string(dir.path().join("etc/b")).unwrap(), "2");
        assert_eq!(std::fs::read_to_string(dir.path().join("opt/y")).unwrap(), "a file now");
    }

    #[test]
    fn a_layer_cannot_leave_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = packed(&[("aa/evil", Some("x"))]);
        bytes[..7].copy_from_slice(b"../evil");
        let sum: u32 = bytes[..512].iter().enumerate().map(|(at, byte)| if (148..156).contains(&at) { 32 } else { u32::from(*byte) }).sum();
        bytes[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        assert!(lay(bytes.as_slice(), &dir.path().join("root")).unwrap_err().to_string().contains("outside of itself"));
        assert!(!dir.path().join("evil").exists());
    }
}
