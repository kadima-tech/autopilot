use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use autopilot_contracts::virtual_desktop::MACOS_GUEST_LIMIT;
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use autopilot_worker_kit::env::raw_var;
use autopilot_worker_kit::paths::home_dir;
use serde_json::Value;
use tokio::process::{Child, Command};

use super::containers::last_line;
use super::{prepare, Power};

pub const SHARE_TAG: &str = "worktree";

/// Where a macOS guest mounts the shared folders.
pub const GUEST_SHARE_ROOT: &str = "/Volumes/My Shared Files";

pub fn host_unsupported() -> Option<String> {
    if !(cfg!(target_os = "macos") && cfg!(target_arch = "aarch64")) {
        return Some(format!(
            "this kind of virtual desktop needs an Apple Silicon Mac (Apple's Virtualization.framework); this computer runs {} on {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    }
    None
}

#[derive(Clone)]
pub struct Tart {
    bin: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub power: Power,
}

/// Tart makes room for a new image by deleting others, also those the user downloaded.
const KEEP_IMAGES: (&str, &str) = ("TART_NO_AUTO_PRUNE", "1");
/// A download stops before the disk is full.
const LEAVE_FREE: u64 = 10 << 30;
const LOOK_AT_DISK: Duration = Duration::from_secs(20);

impl Tart {
    pub fn find() -> Result<Self, String> {
        if let Some(reason) = host_unsupported() {
            return Err(reason);
        }
        Self::installed().ok_or_else(|| {
            "Tart is not installed on this computer, so it cannot start a virtual desktop. Install it with `brew install cirruslabs/cli/tart` \
             (or download it from https://github.com/cirruslabs/tart/releases), then try again."
                .to_owned()
        })
    }

    pub fn installed() -> Option<Self> {
        which_all("tart", &[]).into_iter().next().filter(|_| host_unsupported().is_none()).map(|bin| Tart { bin })
    }

    pub fn bin(&self) -> &Path {
        &self.bin
    }

    fn program(&self) -> String {
        self.bin.display().to_string()
    }

    async fn tart(&self, args: &[&str], timeout: Duration) -> CommandOutput {
        self.tart_with(args, timeout, None).await
    }

    async fn tart_with(&self, args: &[&str], timeout: Duration, stdin: Option<&[u8]>) -> CommandOutput {
        let env = vec![(KEEP_IMAGES.0.to_owned(), KEEP_IMAGES.1.to_owned())];
        command::output(&self.program(), args, CommandOptions { timeout: Some(timeout), stdin, env, ..Default::default() }).await
    }

    /// Runs a command that must work, and says what it was for when it does not.
    pub async fn must(&self, what: &str, args: &[&str], timeout: Duration) -> Result<CommandOutput> {
        let out = self.tart(args, timeout).await;
        if !out.ok() {
            bail!("Tart could not {what}: {}", last_line(&out));
        }
        Ok(out)
    }

    /// Runs a script in a guest whose image has Tart's guest agent.
    pub async fn exec(&self, name: &str, script: &str, stdin: &[u8], timeout: Duration) -> CommandOutput {
        self.tart_with(&["exec", "-i", name, "/bin/zsh", "-lc", script], timeout, Some(stdin)).await
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.bin);
        command.env(KEEP_IMAGES.0, KEEP_IMAGES.1).stdin(Stdio::null());
        command
    }

    /// Starts a virtual machine that goes on when this worker ends.
    pub fn run_apart(&self, name: &str, log: &Path) -> Result<Child> {
        let said = std::fs::File::create(log)?;
        let mut command = self.command();
        command.args(["run", name, "--no-graphics", "--no-audio", "--no-clipboard"]).stdout(said.try_clone()?).stderr(said);
        #[cfg(unix)]
        command.process_group(0);
        command.spawn().map_err(|err| anyhow!("could not start tart: {err}"))
    }

    pub async fn list(&self) -> Result<Vec<Listed>> {
        let out = self.tart(&["list", "--format", "json"], Duration::from_secs(30)).await;
        if !out.ok() {
            bail!("tart list failed: {}", out.stderr.trim());
        }
        Ok(parse_list(&out.stdout))
    }

    pub async fn has_image(&self, image: &str) -> Result<bool> {
        Ok(self.list().await?.iter().any(|vm| vm.name == image))
    }

    pub async fn running(&self) -> Result<Vec<String>> {
        Ok(self.list().await?.into_iter().filter(|vm| vm.power == Power::Running).map(|vm| vm.name).collect())
    }

    pub async fn clone_image(&self, image: &str, name: &str) -> Result<()> {
        let out = self.tart(&["clone", image, name], Duration::from_secs(600)).await;
        if !out.ok() {
            bail!("could not copy the guest image {image}: {}", last_line(&out));
        }
        Ok(())
    }

    pub fn spawn_run(&self, name: &str, share: Option<&Path>) -> Result<Child> {
        let mut command = self.command();
        command.args(["run", name, "--no-graphics", "--vnc-experimental", "--no-audio", "--no-clipboard"]);
        if let Some(share) = share {
            command.arg(format!("--dir={SHARE_TAG}:{}:ro", share.display()));
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        command.spawn().map_err(|err| anyhow!("could not start tart: {err}"))
    }

    pub async fn ip(&self, name: &str) -> Result<String> {
        let out = self.tart(&["ip", name, "--wait", "180"], Duration::from_secs(200)).await;
        let ip = out.stdout.trim();
        if !out.ok() || ip.is_empty() {
            bail!("the desktop did not get a network address: {}", last_line(&out));
        }
        Ok(ip.to_owned())
    }

    pub async fn destroy(&self, name: &str) {
        let _ = self.tart(&["stop", name, "--timeout", "5"], Duration::from_secs(60)).await;
        let _ = self.tart(&["delete", name], Duration::from_secs(120)).await;
    }

    pub fn start_pull(&self, image: &str) {
        let (tart, image) = (self.clone(), image.to_owned());
        prepare::start(&pull_key(&image), move |progress| async move { tart.pull(&image, &progress).await });
    }

    pub async fn pull(&self, image: &str, progress: &prepare::Progress) -> Result<()> {
        let mut command = self.command();
        command.args(["pull", image]);
        let (what, home) = (format!("downloading {image}"), home());
        tokio::select! {
            pulled = prepare::follow_reporting(command, progress, &what) => pulled,
            full = disk_fills(&home) => Err(full),
        }
    }
}

/// Where Tart keeps its images and virtual machines.
fn home() -> PathBuf {
    raw_var("TART_HOME").filter(|home| !home.is_empty()).map_or_else(|| home_dir().join(".tart"), PathBuf::from)
}

async fn disk_fills(dir: &Path) -> anyhow::Error {
    loop {
        let out = command::output("df", &["-k", &dir.display().to_string()], CommandOptions::default()).await;
        if let Some(free) = free_bytes(&out.stdout).filter(|free| *free < LEAVE_FREE) {
            return anyhow!(
                "the disk with {} has only {} GB left, and macOS images are large. Free some space, or set TART_HOME to a folder on a larger disk",
                dir.display(),
                free >> 30
            );
        }
        tokio::time::sleep(LOOK_AT_DISK).await;
    }
}

fn free_bytes(df: &str) -> Option<u64> {
    df.lines().nth(1)?.split_whitespace().nth(3)?.parse::<u64>().ok().map(|blocks| blocks * 1024)
}

fn pull_key(image: &str) -> String {
    format!("tart:{image}")
}

pub fn pull_status(image: &str) -> Option<Result<String, String>> {
    prepare::status(&pull_key(image))
}

pub fn forget_failed_pull(image: &str) {
    prepare::forget_failed(&pull_key(image))
}

pub fn parse_list(text: &str) -> Vec<Listed> {
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    entries
        .iter()
        .filter_map(|entry| {
            let name = entry.get("Name")?.as_str()?.to_owned();
            let power = match entry.get("State").and_then(Value::as_str) {
                Some("running") => Power::Running,
                Some("suspended") => Power::Paused,
                _ => Power::Stopped,
            };
            Some(Listed { name, power })
        })
        .collect()
}

/// The other virtual machines that run, when Tart said there may be no more.
pub fn at_limit(output: &str) -> Option<String> {
    let line = output.lines().find(|line| line.contains("exceeds the system limit"))?;
    Some(line.split_once("other running VMs:").map(|(_, rest)| rest.trim().trim_end_matches(')').trim().to_owned()).unwrap_or_default())
}

pub fn limit_reached(running: &str) -> String {
    let named = if running.is_empty() { String::new() } else { format!(" ({running})") };
    format!("This Mac already runs {MACOS_GUEST_LIMIT} macOS virtual machines{named}, the most Apple allows at once")
}

pub fn limit_refusal(running: &str) -> String {
    format!(
        "{}, so no virtual desktop was started. Another run's desktop must end first: try again later, or finish without the desktop and say so. \
         Nothing was started on the user's own screen.",
        limit_reached(running)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tart_list() {
        let listed = parse_list(
            r#"[{"Source":"OCI","State":"stopped","Running":false,"Name":"ghcr.io/cirruslabs/macos-sequoia-vanilla:latest"},
                {"Source":"local","State":"suspended","Running":false,"Name":"autopilot-device-made_1"},
                {"Source":"local","State":"running","Running":true,"Name":"autopilot-desktop-run_1"}]"#,
        );
        assert_eq!(
            listed,
            vec![
                Listed { name: "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest".into(), power: Power::Stopped },
                Listed { name: "autopilot-device-made_1".into(), power: Power::Paused },
                Listed { name: "autopilot-desktop-run_1".into(), power: Power::Running },
            ]
        );
        assert!(parse_list("not json").is_empty());
    }

    #[test]
    fn explains_the_macos_guest_limit() {
        let message = limit_refusal(&at_limit("The number of VMs exceeds the system limit (other running VMs: a, b)").unwrap());
        assert!(message.contains("already runs 2 macOS virtual machines (a, b)"));
        assert!(message.contains("Nothing was started on the user's own screen"));
        assert_eq!(at_limit("booting"), None);
    }

    #[test]
    fn reads_how_much_space_is_left() {
        let df = "Filesystem 1024-blocks Used Available Capacity iused ifree %iused Mounted on\n/dev/disk3s5 971350180 800000000 58720256 94% 1 2 0% /System/Volumes/Data\n";
        assert_eq!(free_bytes(df), Some(56 << 30));
        assert_eq!(free_bytes("df: no such file"), None);
    }
}
