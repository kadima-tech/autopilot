//! The disk a device starts from: a container image with this worker's tools in it, made in a machine of its own.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, Result};
use autopilot_contracts::made_devices::BUILT_IN_IMAGE;

use super::guest::{SETTINGS, WORKER};
use super::machine::{Machine, Size};
use super::registry::Image;
use super::{programs, Store};
use crate::engines::prepare::Progress;
use crate::engines::recipe::Baked;

/// A disk takes only the room that is used.
pub const DISK_SIZE: &str = "64G";
const DISK: &str = "disk.ext4";
const BAKE: &str = "bake-";
const SIZE: Size = Size { cpus: 4, memory_mb: 4096 };
const INSTALL: Duration = Duration::from_secs(1800);
const CHECK: Duration = Duration::from_secs(60);

/// What `deploy/docker/Dockerfile` makes a device from, and how.
const BASE: &str = "node:22-trixie-slim";
const SETUP: [(&str, &str); 4] = [
    ("installing the system's packages", include_str!("../../../../../deploy/docker/setup/os.sh")),
    ("installing the tools for builds", include_str!("../../../../../deploy/docker/setup/tools.sh")),
    ("installing the harnesses", include_str!("../../../../../deploy/docker/setup/harnesses.sh")),
    ("preparing it for work", include_str!("../../../../../deploy/docker/setup/device.sh")),
];
const ENV: [(&str, &str); 4] = [
    ("PNPM_HOME", "/pnpm"),
    ("PATH", "/pnpm:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/home/node/.local/bin"),
    ("COREPACK_ENABLE_DOWNLOAD_PROMPT", "0"),
    ("GIT_TERMINAL_PROMPT", "0"),
];
/// What any image must have for a device to work in it.
const NEEDED: &str = "for needed in setpriv git tar; do command -v $needed >/dev/null || { echo \"it has no $needed\" >&2; exit 1; }; done; id node >/dev/null && mkdir -p /data /home/node && chown node:node /data /home/node";

/// The name of the disk that an image makes now.
pub fn baked(image: &str) -> Baked {
    let steps = if image == BUILT_IN_IMAGE { SETUP.map(|(_, script)| script).join("\n") } else { NEEDED.to_owned() };
    Baked::now("", &[image, BASE, &steps])
}

impl Store {
    pub fn image(&self, baked: &Baked) -> PathBuf {
        self.images().join(baked.name()).join(DISK)
    }

    pub fn bake(&self, baked: &Baked) -> Machine {
        self.machine(&format!("{BAKE}{}", baked.name()))
    }
}

/// The name of the disk this machine was making.
pub fn bakes(machine: &Machine) -> Option<&str> {
    machine.name.strip_prefix(BAKE)
}

pub async fn make(store: Store, image: String, baked: Baked, progress: Progress) -> Result<()> {
    programs::ready(&store, Some(&progress)).await?;
    let machine = store.bake(&baked);
    machine.destroy().await?;
    let made = fill(&machine, &store, &image, &progress).await;
    let kept = match made {
        Ok(()) => keep(&store, &machine, &baked),
        Err(err) => Err(err),
    };
    let gone = machine.destroy().await;
    kept.and(gone)
}

async fn fill(machine: &Machine, store: &Store, image: &str, progress: &Progress) -> Result<()> {
    let built_in = image == BUILT_IN_IMAGE;
    progress.set("downloading its image");
    let mut from = Image::find(if built_in { BASE } else { image }).await?;
    machine.make(SIZE, None).await?;
    machine.start().await?;
    let folder = tempfile::tempdir_in(store.programs())?;
    for number in 0..from.layers() {
        progress.set(&format!("downloading its image: part {} of {}", number + 1, from.layers()));
        let file = folder.path().join("layer");
        machine.layer(from.layer(number, &file).await?).await.context("could not unpack the image")?;
    }
    let own = ENV.iter().filter(|_| built_in).map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
    let env: Vec<(String, String)> = from.env.iter().cloned().chain(own).collect();
    // The names and the network of a machine are written as it starts, over those of its image.
    machine.stop().await?;
    machine.start().await?;
    machine.must("write down what the image sets", &["sh", "-c", &format!("cat > {SETTINGS}")], &serde_json::to_vec(&env)?, CHECK).await?;
    if built_in {
        for (doing, script) in SETUP {
            progress.set(doing);
            machine.must(doing, &["sh", "-s"], script.as_bytes(), INSTALL).await?;
        }
    }
    machine.must("find what a device needs", &["sh", "-c", NEEDED], b"", CHECK).await?;
    machine.must("run the worker of this computer", &[WORKER, "--help"], b"", CHECK).await?;
    machine.stop().await
}

fn keep(store: &Store, machine: &Machine, baked: &Baked) -> Result<()> {
    let disk = store.image(baked);
    std::fs::create_dir_all(disk.parent().context("the folder of an image")?)?;
    std::fs::rename(machine.disk(), disk)?;
    for old in std::fs::read_dir(store.images())?.flatten() {
        if baked.supersedes(&old.file_name().to_string_lossy()) {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_has_what_the_dockerfile_gives_one() {
        let dockerfile = include_str!("../../../../../deploy/docker/Dockerfile");
        assert!(dockerfile.contains("ARG NODE_VERSION=22\n") && dockerfile.contains("FROM node:${NODE_VERSION}-trixie-slim AS base"), "{BASE}");
        let mut at = 0;
        for name in ["os", "tools", "harnesses", "device"] {
            let runs = dockerfile[at..].find(&format!("sh /setup/{name}.sh")).unwrap_or_else(|| panic!("{name}.sh runs after the one before"));
            at += runs;
        }
        for (name, value) in ENV.iter().filter(|(name, _)| *name != "PATH") {
            assert!(dockerfile.contains(&format!("{name}={value}")), "{name}");
        }
        assert!(dockerfile.contains("PATH=/pnpm:$PATH") && dockerfile.contains(r#"PATH="${PATH}:/home/node/.local/bin""#));
    }
}
