//! What every machine needs besides its disk: Firecracker, a kernel, and the archive with this worker in it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Result};
use autopilot_worker_kit::http::client;
use sha2::{Digest as _, Sha256};

use super::{archive, own_program, Store};
use crate::download::{fetch, hex};
use crate::engines::prepare::Progress;

/// The release of Firecracker, and the build of its project's kernel, that machines run on.
const FIRECRACKER: &str = "v1.19.0";
const KERNEL_BUILD: &str = "20261230-4c4355622379-0";
const KERNEL: &str = "6.1.188";
const LIMIT: Duration = Duration::from_secs(600);

/// The digests of both for one kind of processor.
pub struct Pinned {
    arch: &'static str,
    firecracker: &'static str,
    kernel: &'static str,
}

pub const PINNED: Option<Pinned> = if cfg!(target_arch = "x86_64") {
    Some(Pinned {
        arch: "x86_64",
        firecracker: "400ed33374acad0ab938d0462bfcc4b86a972ea0ae36c8caaab2cf9dc9df5d4a",
        kernel: "265189323346372392537a02b866f874122027a82350d9dfacca2edc44beef85",
    })
} else if cfg!(target_arch = "aarch64") {
    Some(Pinned {
        arch: "aarch64",
        firecracker: "73ff6d342a3a318c8c233325dbcbc422ee40713ea174d53c190bf76cd2f6d19d",
        kernel: "41b9942ff1b685dff67aa5250a960c7442dc4f98fc645a7452b16e1fc731e259",
    })
} else {
    None
};

#[derive(Clone)]
pub struct Programs {
    pub firecracker: PathBuf,
    pub kernel: PathBuf,
    pub start: PathBuf,
}

/// Gets what is not there yet.
pub async fn ready(store: &Store, progress: Option<&Progress>) -> Result<Programs> {
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = ONE_AT_A_TIME.lock().await;
    let pinned = PINNED.ok_or_else(|| anyhow!("Firecracker does not run on this processor"))?;
    let folder = store.programs();
    let say = |what: &str| if let Some(progress) = progress { progress.set(what) };
    let kernel = folder.join(format!("vmlinux-{KERNEL}"));
    if !kernel.exists() {
        say("downloading a Linux kernel");
        let url = format!("https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/{KERNEL_BUILD}/{}/vmlinux-{KERNEL}", pinned.arch);
        fetch(client().get(url), pinned.kernel, &kernel, LIMIT).await.map_err(|err| anyhow!("could not download the kernel of a virtual machine: {err}"))?;
    }
    let firecracker = folder.join(format!("firecracker-{FIRECRACKER}"));
    if !firecracker.exists() {
        say("downloading Firecracker");
        let url = format!("https://github.com/firecracker-microvm/firecracker/releases/download/{FIRECRACKER}/firecracker-{FIRECRACKER}-{}.tgz", pinned.arch);
        let packed = folder.join("firecracker.tgz");
        fetch(client().get(url), pinned.firecracker, &packed, LIMIT).await.map_err(|err| anyhow!("could not download Firecracker: {err}"))?;
        let (from, to) = (packed.clone(), firecracker.clone());
        tokio::task::spawn_blocking(move || unpack(&from, &format!("firecracker-{FIRECRACKER}-{}", pinned.arch), &to)).await??;
        std::fs::remove_file(packed)?;
    }
    Ok(Programs { firecracker, kernel, start: start(&folder).await? })
}

fn unpack(packed: &Path, name: &str, to: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(packed)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.file_name().is_some_and(|file| file == name) {
            let partial = to.with_extension("partial");
            entry.unpack(&partial)?;
            return Ok(std::fs::rename(partial, to)?);
        }
    }
    Err(anyhow!("the release of Firecracker has no {name}"))
}

/// Every build of the worker has an archive of its own; those of other builds go.
async fn start(folder: &Path) -> Result<PathBuf> {
    let program = own_program();
    let read = program.clone();
    let digest = tokio::task::spawn_blocking(move || std::io::Result::Ok(hex(&Sha256::digest(std::fs::read(read)?)))).await??;
    let start = folder.join(format!("start-{}.cpio", &digest[..12]));
    if !start.exists() {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        archive::write(&program, std::io::BufWriter::new(&mut file)).await?;
        file.persist(&start)?;
        for old in std::fs::read_dir(folder)?.flatten() {
            if old.path() != start && old.file_name().to_string_lossy().starts_with("start-") {
                let _ = std::fs::remove_file(old.path());
            }
        }
    }
    Ok(start)
}
