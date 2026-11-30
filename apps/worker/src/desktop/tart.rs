//! Virtual machines through Tart (<https://tart.run>), the command-line
//! front end to Apple's Virtualization.framework on Apple Silicon.
//!
//! Tart is the user's install (Homebrew `cirruslabs/cli/tart`), never
//! bundled. Every machine the worker makes is named with
//! [`VM_PREFIX`], so one left by a worker that crashed is found and deleted
//! when the next one starts.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// Every machine a worker starts is named `autopilot-desktop-<run>`.
pub const VM_PREFIX: &str = "autopilot-desktop-";

/// The folder the run's checkout is shared as, read-only.
pub const SHARE_TAG: &str = "worktree";

/// Where a macOS guest mounts the shared folders.
pub const GUEST_SHARE_ROOT: &str = "/Volumes/My Shared Files";

/// The machine name for a run.
pub fn vm_name(run_id: &str) -> String {
    let safe: String = run_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    format!("{VM_PREFIX}{safe}")
}

/// Why this computer cannot run a virtual desktop, or `None` when it can.
pub fn host_unsupported() -> Option<String> {
    if !(cfg!(target_os = "macos") && cfg!(target_arch = "aarch64")) {
        return Some(format!(
            "virtual desktops need an Apple Silicon Mac (Apple's Virtualization.framework); this computer runs {} on {}",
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

/// One machine as `tart list` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub running: bool,
    pub oci: bool,
}

impl Tart {
    /// The installed `tart`, or what to do without one.
    pub fn find() -> Result<Self, String> {
        if let Some(reason) = host_unsupported() {
            return Err(reason);
        }
        which_all("tart", &[]).into_iter().next().map(|bin| Tart { bin }).ok_or_else(|| {
            "Tart is not installed on this computer, so it cannot start a virtual desktop. Install it with `brew install cirruslabs/cli/tart` \
             (or download it from https://github.com/cirruslabs/tart/releases), then try again."
                .to_owned()
        })
    }

    fn program(&self) -> String {
        self.bin.display().to_string()
    }

    async fn tart(&self, args: &[&str], timeout: Duration) -> CommandOutput {
        command::output(&self.program(), args, CommandOptions { timeout: Some(timeout), ..Default::default() }).await
    }

    /// Every machine Tart knows on this computer.
    pub async fn list(&self) -> Result<Vec<Listed>> {
        let out = self.tart(&["list", "--format", "json"], Duration::from_secs(30)).await;
        if !out.ok() {
            bail!("tart list failed: {}", out.stderr.trim());
        }
        Ok(parse_list(&out.stdout))
    }

    /// Whether `image` is already on this computer.
    pub async fn has_image(&self, image: &str) -> Result<bool> {
        Ok(self.list().await?.iter().any(|vm| vm.name == image))
    }

    /// Machines running now, by name.
    pub async fn running(&self) -> Result<Vec<String>> {
        Ok(self.list().await?.into_iter().filter(|vm| vm.running).map(|vm| vm.name).collect())
    }

    /// A copy-on-write clone of `image` named `name`.
    pub async fn clone_image(&self, image: &str, name: &str) -> Result<()> {
        let out = self.tart(&["clone", image, name], Duration::from_secs(600)).await;
        if !out.ok() {
            bail!("could not copy the guest image {image}: {}", last_line(&out));
        }
        Ok(())
    }

    /// Boot `name` with no window on the host: its screen is served over VNC on loopback.
    pub fn spawn_run(&self, name: &str, share: Option<&Path>) -> Result<Child> {
        let mut command = Command::new(&self.bin);
        command.args(["run", name, "--no-graphics", "--vnc-experimental", "--no-audio", "--no-clipboard"]);
        if let Some(share) = share {
            command.arg(format!("--dir={SHARE_TAG}:{}:ro", share.display()));
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        command.spawn().map_err(|err| anyhow!("could not start tart: {err}"))
    }

    /// The machine's address on the host-only network.
    pub async fn ip(&self, name: &str) -> Result<String> {
        let out = self.tart(&["ip", name, "--wait", "180"], Duration::from_secs(200)).await;
        let ip = out.stdout.trim();
        if !out.ok() || ip.is_empty() {
            bail!("the desktop did not get a network address: {}", last_line(&out));
        }
        Ok(ip.to_owned())
    }

    /// Stop and delete `name`; whatever is already gone is fine.
    pub async fn destroy(&self, name: &str) {
        let _ = self.tart(&["stop", name, "--timeout", "5"], Duration::from_secs(60)).await;
        let _ = self.tart(&["delete", name], Duration::from_secs(120)).await;
    }

    /// Pull `image` in the background, once; `pull_status` reports how far it got.
    pub fn start_pull(&self, image: &str) {
        {
            let mut table = pulls().lock().unwrap_or_else(|p| p.into_inner());
            if table.get(image).is_some_and(|pull| pull.lock().unwrap_or_else(|p| p.into_inner()).error.is_none()) {
                return;
            }
            table.insert(image.to_owned(), Arc::new(Mutex::new(Pull::default())));
        }
        let state = pulls().lock().unwrap_or_else(|p| p.into_inner()).get(image).cloned().expect("just inserted");
        let (bin, image) = (self.bin.clone(), image.to_owned());
        tokio::spawn(async move {
            let result = pull(&bin, &image, &state).await;
            match result {
                Ok(()) => {
                    pulls().lock().unwrap_or_else(|p| p.into_inner()).remove(&image);
                }
                Err(err) => state.lock().unwrap_or_else(|p| p.into_inner()).error = Some(err.to_string()),
            }
        });
    }
}

/// A background `tart pull`: its last progress line, or why it failed.
#[derive(Default)]
pub struct Pull {
    pub progress: String,
    pub error: Option<String>,
}

fn pulls() -> &'static Mutex<HashMap<String, Arc<Mutex<Pull>>>> {
    static PULLS: OnceLock<Mutex<HashMap<String, Arc<Mutex<Pull>>>>> = OnceLock::new();
    PULLS.get_or_init(Default::default)
}

/// How a pull of `image` is going: `None` when none runs or ran.
pub fn pull_status(image: &str) -> Option<Result<String, String>> {
    let pulls = pulls().lock().unwrap_or_else(|p| p.into_inner());
    let pull = pulls.get(image)?.lock().unwrap_or_else(|p| p.into_inner());
    Some(match &pull.error {
        Some(error) => Err(error.clone()),
        None => Ok(if pull.progress.is_empty() { "starting".to_owned() } else { pull.progress.clone() }),
    })
}

/// Forget a failed pull so the next start tries again.
pub fn forget_failed_pull(image: &str) {
    let mut pulls = pulls().lock().unwrap_or_else(|p| p.into_inner());
    if pulls.get(image).is_some_and(|pull| pull.lock().unwrap_or_else(|p| p.into_inner()).error.is_some()) {
        pulls.remove(image);
    }
}

async fn pull(bin: &Path, image: &str, state: &Arc<Mutex<Pull>>) -> Result<()> {
    let mut child = Command::new(bin).args(["pull", image]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let mut lines = BufReader::new(stdout).lines();
    let mut last = String::new();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim().to_owned();
        if !line.is_empty() {
            state.lock().unwrap_or_else(|p| p.into_inner()).progress = line.clone();
            last = line;
        }
    }
    let status = child.wait().await?;
    if !status.success() {
        let mut stderr = String::new();
        if let Some(mut err) = child.stderr.take() {
            use tokio::io::AsyncReadExt;
            let _ = err.read_to_string(&mut stderr).await;
        }
        let reason = stderr.lines().rfind(|line| !line.trim().is_empty()).unwrap_or(&last).trim().to_owned();
        bail!("downloading {image} failed: {reason}");
    }
    Ok(())
}

fn last_line(out: &CommandOutput) -> String {
    let text = if out.stderr.trim().is_empty() { &out.stdout } else { &out.stderr };
    text.lines().rfind(|line| !line.trim().is_empty()).unwrap_or("no output").trim().to_owned()
}

/// `tart list --format json`, read leniently.
pub fn parse_list(text: &str) -> Vec<Listed> {
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    entries
        .iter()
        .filter_map(|entry| {
            let name = entry.get("Name")?.as_str()?.to_owned();
            let running = entry.get("Running").and_then(Value::as_bool).unwrap_or(false)
                || entry.get("State").and_then(Value::as_str) == Some("running");
            let oci = entry.get("Source").and_then(Value::as_str) == Some("OCI");
            Some(Listed { name, running, oci })
        })
        .collect()
}

/// Turn Virtualization.framework's refusal of another guest into what the agent should do.
pub fn limit_message(output: &str, limit: usize) -> Option<String> {
    let line = output.lines().find(|line| line.contains("exceeds the system limit"))?;
    let others = line.split_once("other running VMs:").map(|(_, rest)| rest.trim().trim_end_matches(')').trim().to_owned()).unwrap_or_default();
    Some(limit_refusal(limit, &others))
}

/// The refusal when this Mac already runs as many macOS guests as Apple allows.
pub fn limit_refusal(limit: usize, running: &str) -> String {
    let named = if running.is_empty() { String::new() } else { format!(" ({running})") };
    format!(
        "This Mac already runs {limit} macOS virtual machines{named}, the most Apple allows at once, so no virtual desktop was started. \
         Another run's desktop must end first: try again later, or finish without the desktop and say so. Nothing was started on the user's own screen."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_machine_after_its_run() {
        assert_eq!(vm_name("run_1a2b"), "autopilot-desktop-run_1a2b");
        assert_eq!(vm_name("run/../x"), "autopilot-desktop-run----x");
    }

    #[test]
    fn reads_tart_list() {
        let listed = parse_list(
            r#"[{"Source":"OCI","State":"stopped","Running":false,"Name":"ghcr.io/cirruslabs/macos-sequoia-vanilla:latest"},
                {"Source":"local","State":"running","Running":true,"Name":"autopilot-desktop-run_1"}]"#,
        );
        assert_eq!(
            listed,
            vec![
                Listed { name: "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest".into(), running: false, oci: true },
                Listed { name: "autopilot-desktop-run_1".into(), running: true, oci: false },
            ]
        );
        assert!(parse_list("not json").is_empty());
    }

    #[test]
    fn explains_the_macos_guest_limit() {
        let message = limit_message("The number of VMs exceeds the system limit (other running VMs: a, b)", 2).unwrap();
        assert!(message.contains("already runs 2 macOS virtual machines (a, b)"));
        assert!(message.contains("Nothing was started on the user's own screen"));
        assert_eq!(limit_message("booting", 2), None);
    }
}
