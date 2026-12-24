//! macOS devices: a virtual machine with Tart, from an image that has Tart's guest agent.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use autopilot_contracts::made_devices::{Driver, WantedDevice};
use autopilot_contracts::virtual_desktop::MACOS_GUEST_LIMIT;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::{mirror, Boot, DeviceDriver, Found, Later, PREFIX, SLOW, TICKET_ENV};
use crate::desktop::guest::quote;
use crate::desktop::linux::last_line;
use crate::desktop::owner::Owner;
use crate::desktop::prepare::{self, Progress};
use crate::desktop::tart::{at_limit, limit_reached, Tart};

const IMAGE_PREFIX: &str = "autopilot-image-";
const BAKE_PREFIX: &str = "autopilot-bake-";
const JOB: &str = "device:tart:";
/// How long the harnesses in an image stay as they are.
const FRESH: u64 = 14 * 24 * 3600;
/// macOS takes seconds to start from a fast disk, and many minutes from a slow external one.
const BOOT: Duration = Duration::from_secs(1200);
const ANSWER: Duration = Duration::from_secs(30);
const INSTALL: Duration = Duration::from_secs(1800);
const COPY: Duration = Duration::from_secs(600);
const SHUT_DOWN: Duration = Duration::from_secs(30);

const DIR: &str = ".autopilot-device";
const AGENT: &str = "Library/LaunchAgents/dev.autopilot.device.plist";
const DATA: &str = "/Users/admin/.autopilot-device/data";

const HARNESSES: &str = r#"set -e
command -v npm >/dev/null || brew install node
npm install -g --no-fund --no-audit @anthropic-ai/claude-code@latest @openai/codex@latest opencode-ai@latest
claude --version && codex --version && opencode --version
sync"#;
const RUN: &str = r#"#!/bin/zsh -l
. "$HOME/.autopilot-device/env"
git config --global user.name "${AUTOPILOT_GIT_NAME:-Autopilot}"
git config --global user.email "${AUTOPILOT_GIT_EMAIL:-autopilot@localhost}"
git config --global init.defaultBranch main
cd "$HOME"
exec "$HOME/.autopilot-device/autopilot-worker" device
"#;
const LAUNCH: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>dev.autopilot.device</string>
<key>ProgramArguments</key><array><string>/Users/admin/.autopilot-device/run</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>ProcessType</key><string>Interactive</string>
<key>StandardOutPath</key><string>/Users/admin/.autopilot-device/worker.log</string>
<key>StandardErrorPath</key><string>/Users/admin/.autopilot-device/worker.log</string>
</dict></plist>
"#;
const PARCEL: &str = "$HOME/.autopilot-parcel";
/// `tart exec` loses its connection when some 35 MB go into it at once.
const PART: usize = 8 << 20;
const LINK: &str = r#". "$HOME/.autopilot-device/env" && exec "$HOME/.autopilot-device/autopilot-worker" device-link"#;

pub struct Vms {
    owner: Owner,
    logs: PathBuf,
    tart: Option<Tart>,
}

impl Vms {
    pub fn of(data_dir: &Path) -> Self {
        Vms { owner: Owner::of(data_dir), logs: data_dir.join("device-logs"), tart: Tart::installed() }
    }

    fn name(&self, device_id: &str) -> String {
        self.owner.name(PREFIX, device_id)
    }

    fn tart(&self) -> Result<&Tart> {
        self.tart.as_ref().ok_or_else(|| anyhow!("Tart is not installed on this computer"))
    }

    fn log(&self, name: &str) -> PathBuf {
        self.logs.join(format!("{name}.log"))
    }

    /// Starts a virtual machine and waits until commands run in it.
    async fn start(&self, name: &str) -> Result<()> {
        let tart = self.tart()?;
        let running = tart.running().await?;
        if running.len() >= MACOS_GUEST_LIMIT {
            bail!(Later(limit_reached(&running.join(", "))));
        }
        std::fs::create_dir_all(&self.logs)?;
        let (log, deadline) = (self.log(name), Instant::now() + BOOT);
        let mut process = tart.run_apart(name, &log)?;
        while Instant::now() < deadline {
            if let Some(status) = process.try_wait()? {
                let said = std::fs::read_to_string(&log).unwrap_or_default();
                match at_limit(&said) {
                    Some(others) => bail!(Later(limit_reached(&others))),
                    None => bail!("the virtual machine stopped while starting ({status}): {}", said.trim()),
                }
            }
            if tart.exec(name, "true", b"", ANSWER).await.ok() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let _ = tart.must("stop it", &["stop", name], SLOW).await;
        bail!("the virtual machine did not answer within {} minutes; its image needs Tart's guest agent", BOOT.as_secs() / 60)
    }

    async fn inside(&self, name: &str, what: &str, script: &str, stdin: &[u8], limit: Duration) -> Result<()> {
        let out = self.tart()?.exec(name, script, stdin, limit).await;
        if !out.ok() {
            bail!("could not {what} in the virtual machine: {}", last_line(&out));
        }
        Ok(())
    }

    /// The image of the template with the harnesses in it, so that a new device has them at once.
    async fn bake(&self, image: &str, baked: &str, progress: &Progress) -> Result<()> {
        let tart = self.tart()?;
        if !tart.has_image(image).await? {
            tart.pull(image, progress).await?;
        }
        let name = self.owner.name(BAKE_PREFIX, baked.trim_start_matches(IMAGE_PREFIX));
        progress.set("adding the harnesses to its image");
        tart.clone_image(image, &name).await?;
        let made = self.fill(&name, progress).await;
        let made = match made {
            Ok(()) => tart.must("keep the image", &["rename", &name, baked], SLOW).await.map(drop),
            Err(err) => Err(err),
        };
        if made.is_err() {
            tart.destroy(&name).await;
            return made;
        }
        for old in tart.list().await?.iter().filter(|vm| superseded(&vm.name, baked)) {
            tart.destroy(&old.name).await;
        }
        Ok(())
    }

    async fn fill(&self, name: &str, progress: &Progress) -> Result<()> {
        while let Err(err) = self.start(name).await {
            if !err.is::<Later>() {
                return Err(err);
            }
            progress.set(&format!("{err}; waiting for one to end"));
            tokio::time::sleep(super::WHILE_WAITING).await;
        }
        progress.set("adding the harnesses to its image");
        self.inside(name, "install the harnesses", HARNESSES, b"", INSTALL).await?;
        self.halt(name).await
    }

    /// `tart stop` cuts the power, so macOS shuts down first.
    async fn halt(&self, name: &str) -> Result<()> {
        let (tart, deadline) = (self.tart()?, Instant::now() + SHUT_DOWN);
        let _ = tart.exec(name, "sync; sudo -n shutdown -h now", b"", SHUT_DOWN).await;
        while Instant::now() < deadline {
            if !tart.running().await?.iter().any(|running| running == name) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        tart.must("stop the virtual machine", &["stop", name], SLOW).await.map(drop)
    }

    async fn furnish(&self, name: &str, device: &WantedDevice, boot: &Boot) -> Result<()> {
        self.start(name).await?;
        self.unpack(name, "copy your configuration", &boot.home).await?;
        self.unpack(name, "copy the worker", &parts(device, boot)?).await?;
        self.inside(name, "start the worker", &launch(boot.alias.as_deref()), b"", COPY).await
    }

    /// Unpacks an archive in the home directory.
    async fn unpack(&self, name: &str, what: &str, archive: &[u8]) -> Result<()> {
        for part in archive.chunks(PART) {
            self.inside(name, what, &format!("cat >> \"{PARCEL}\""), part, COPY).await?;
        }
        self.inside(name, what, &format!("tar -xf \"{PARCEL}\" -C \"$HOME\" && rm \"{PARCEL}\""), b"", COPY).await
    }
}

/// The worker of a device, with what it must know and what starts it.
fn parts(device: &WantedDevice, boot: &Boot) -> Result<Vec<u8>> {
    let worker = std::fs::read(std::env::current_exe()?)?;
    let mut archive = tar::Builder::new(Vec::new());
    for (path, mode, bytes) in [
        (format!("{DIR}/autopilot-worker"), 0o755, worker.as_slice()),
        (format!("{DIR}/env"), 0o600, settings(device, boot).as_bytes()),
        (format!("{DIR}/run"), 0o755, RUN.as_bytes()),
        (AGENT.to_owned(), 0o644, LAUNCH.as_bytes()),
    ] {
        mirror::put(&mut archive, &path, tar::EntryType::Regular, mode, bytes)?;
    }
    Ok(archive.into_inner()?)
}

fn settings(device: &WantedDevice, boot: &Boot) -> String {
    let own = [(TICKET_ENV, device.ticket.as_deref().unwrap_or_default()), ("AUTOPILOT_RUNTIME_KEY_STORE", "file")].map(|(name, value)| (name.to_owned(), value.to_owned()));
    boot.settings(device, DATA).into_iter().chain(own).map(|(name, value)| format!("export {name}={}\n", quote(&value))).collect()
}

fn launch(alias: Option<&str>) -> String {
    let named = alias.map(|alias| format!("echo {} | sudo -n tee -a /etc/hosts >/dev/null && ", quote(&format!("127.0.0.1 {alias}")))).unwrap_or_default();
    format!("mkdir -p \"$HOME/{DIR}/data\" && {named}launchctl bootstrap gui/$(id -u) \"$HOME/{AGENT}\"")
}

/// Another recipe has another name, and so has the same recipe some weeks later.
fn baked(image: &str, now: u64) -> String {
    let digest = Sha256::new().chain_update(image).chain_update([0u8]).chain_update(HARNESSES).finalize();
    let recipe: String = digest.iter().take(6).map(|byte| format!("{byte:02x}")).collect();
    format!("{IMAGE_PREFIX}{recipe}-{}", now / FRESH)
}

fn superseded(name: &str, baked: &str) -> bool {
    let recipe = |name: &str| name.strip_prefix(IMAGE_PREFIX)?.split_once('-').map(|(recipe, _)| recipe.to_owned());
    name != baked && recipe(name).is_some() && recipe(name) == recipe(baked)
}

fn baked_now(image: &str) -> String {
    baked(image, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs())
}

#[async_trait]
impl DeviceDriver for Vms {
    fn driver(&self) -> Driver {
        Driver::Tart
    }

    async fn prepare(&self, image: &str) -> Option<Result<String, String>> {
        let baked = baked_now(image);
        let there = match self.tart() {
            Ok(tart) => tart.has_image(&baked).await,
            Err(problem) => Err(problem),
        };
        let there = match there {
            Ok(there) => there,
            Err(problem) => return Some(Err(format!("{problem:#}"))),
        };
        let vms = Vms { owner: self.owner.clone(), logs: self.logs.clone(), tart: self.tart.clone() };
        let (key, image) = (format!("{JOB}{baked}"), image.to_owned());
        prepare::ensure(&key, there, move |progress| async move { vms.bake(&image, &baked, &progress).await })
            .map(|made| made.map(|doing| format!("preparing its image, which takes long the first time ({doing})")))
    }

    async fn only_prepare(&self, images: &[String]) {
        let wanted: Vec<String> = images.iter().map(|image| format!("{JOB}{}", baked_now(image))).collect();
        prepare::stop_others(JOB, &wanted);
        let Some(tart) = &self.tart else { return };
        for vm in tart.list().await.unwrap_or_default() {
            let of = self.owner.id_in(BAKE_PREFIX, &vm.name).map(|recipe| format!("{JOB}{IMAGE_PREFIX}{recipe}"));
            if of.is_some_and(|job| !matches!(prepare::status(&job), Some(Ok(_)))) {
                tart.destroy(&vm.name).await;
            }
        }
    }

    async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()> {
        let (tart, name) = (self.tart()?, self.name(&device.device_id));
        tart.clone_image(&baked_now(&device.image), &name).await?;
        let size = ["set", &name, "--cpu", &device.cpus.to_string(), "--memory", &device.memory_mb.to_string()];
        let made = match tart.must("set its size", &size, SLOW).await {
            Ok(_) => self.furnish(&name, device, boot).await,
            Err(err) => Err(err),
        };
        if made.is_err() {
            let _ = self.destroy(&device.device_id).await;
        }
        made
    }

    async fn list(&self) -> Option<Vec<Found>> {
        let listed = self.tart().ok()?.list().await.ok()?;
        let read = |vm: crate::desktop::tart::Listed| Some(Found { device_id: self.owner.id_in(PREFIX, &vm.name)?.to_owned(), power: vm.power });
        Some(listed.into_iter().filter_map(read).collect())
    }

    fn reach(&self, device_id: &str) -> (PathBuf, Vec<String>) {
        let bin = self.tart.as_ref().map(|tart| tart.bin().to_owned()).unwrap_or_default();
        (bin, ["exec", "-i", &self.name(device_id), "/bin/zsh", "-c", LINK].map(str::to_owned).to_vec())
    }

    async fn suspend(&self, device_id: &str) -> Result<()> {
        self.halt(&self.name(device_id)).await
    }

    async fn resume(&self, device_id: &str) -> Result<()> {
        self.start(&self.name(device_id)).await
    }

    async fn destroy(&self, device_id: &str) -> Result<()> {
        let (tart, name) = (self.tart()?, self.name(device_id));
        tart.destroy(&name).await;
        if tart.has_image(&name).await? {
            bail!("Tart could not delete the virtual machine {name}");
        }
        let _ = std::fs::remove_file(self.log(&name));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> WantedDevice {
        WantedDevice {
            device_id: "made_1".into(),
            name: "Sam's macOS 1".into(),
            driver: Driver::Tart.as_str().into(),
            image: "ghcr.io/cirruslabs/macos-tahoe-base:latest".into(),
            cpus: 4,
            memory_mb: 8192,
            awake: true,
            ticket: Some("the-ticket".into()),
            serves: None,
        }
    }

    #[test]
    fn a_device_gets_the_worker_of_its_host_and_what_it_must_know() {
        let boot = Boot { env: vec![("CONTROL_URL".into(), "wss://a.example/api/worker".into())], alias: Some("a.example".into()), home: Vec::new() };
        let packed = parts(&device(), &boot).unwrap();
        let mut modes = std::collections::BTreeMap::new();
        for entry in tar::Archive::new(packed.as_slice()).entries().unwrap() {
            let entry = entry.unwrap();
            modes.insert(entry.path().unwrap().display().to_string(), entry.header().mode().unwrap());
        }
        assert_eq!(modes[".autopilot-device/env"], 0o600, "it holds the ticket");
        assert_eq!((modes[".autopilot-device/autopilot-worker"], modes[AGENT]), (0o755, 0o644));
        let settings = settings(&device(), &boot);
        assert!(settings.contains("export RUNTIME_NAME='Sam'\\''s macOS 1'\n") && settings.contains("export CONTROL_URL='wss://a.example/api/worker'\n"), "{settings}");
        assert!(launch(boot.alias.as_deref()).contains("echo '127.0.0.1 a.example' | sudo -n tee -a /etc/hosts"));
        assert!(!launch(None).contains("/etc/hosts"));
    }

    #[test]
    fn an_image_is_made_again_when_its_recipe_changes_or_it_gets_old() {
        let (base, xcode) = (baked("base", 0), baked("xcode", 0));
        assert_ne!(base, xcode);
        assert_eq!(baked("base", FRESH - 1), base);
        let later = baked("base", FRESH);
        assert!(superseded(&base, &later) && !superseded(&later, &later) && !superseded(&xcode, &later));
        assert!(!superseded("autopilot-device-aaaaaaaa-made_1", &later) && !superseded("ghcr.io/cirruslabs/macos-tahoe-base:latest", &later));
    }
}
