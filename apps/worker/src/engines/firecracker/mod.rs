//! Firecracker: a Linux virtual machine in a second, on a Linux computer with KVM. Everything runs as the user of the
//! worker. A machine has no network card; the guest's first process is this worker too, and the host reaches it over
//! vsock for commands, files and the network.

mod archive;
pub mod guest;
pub mod image;
pub mod machine;
mod network;
mod programs;
mod registry;
mod vsock;

use std::path::{Path, PathBuf};

use autopilot_worker_kit::binaries::which_all;

const KVM: &str = "/dev/kvm";

/// Why no machine can run here.
pub fn problem() -> Option<String> {
    if programs::PINNED.is_none() {
        return Some(format!("Firecracker does not run on {} processors", std::env::consts::ARCH));
    }
    match std::fs::OpenOptions::new().read(true).write(true).open(KVM) {
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Some(format!("this user may not use {KVM}. Run `sudo usermod -aG kvm $USER`, sign in again and restart the worker"));
        }
        Err(_) => return Some(format!("this computer has no {KVM}. Turn on virtualization in its firmware, or nested virtualization when it is a virtual machine itself")),
        Ok(_) => {}
    }
    mke2fs().err()
}

fn mke2fs() -> Result<PathBuf, String> {
    let there = which_all("mke2fs", &["/usr/sbin".into(), "/sbin".into()]).into_iter().next();
    there.ok_or_else(|| "it has no mke2fs to make a disk with. Install the package e2fsprogs".into())
}

/// The program of this worker, also once the file it started from was replaced.
pub fn own_program() -> PathBuf {
    #[cfg(test)]
    if let Some(built) = std::env::var_os("AUTOPILOT_TEST_WORKER") {
        return built.into();
    }
    PathBuf::from("/proc/self/exe")
}

/// Where a worker keeps what its machines need, and the machines.
#[derive(Clone)]
pub struct Store(PathBuf);

impl Store {
    pub fn of(data_dir: &Path) -> Self {
        Store(data_dir.join("firecracker"))
    }

    fn programs(&self) -> PathBuf {
        self.0.join("programs")
    }

    fn images(&self) -> PathBuf {
        self.0.join("images")
    }

    fn machines(&self) -> PathBuf {
        self.0.join("machines")
    }
}

/// Tests that start machines need KVM and a built worker, so they are asked for by naming that worker.
#[cfg(test)]
pub fn tested() -> Option<Store> {
    std::env::var_os("AUTOPILOT_TEST_WORKER")?;
    assert_eq!(problem(), None);
    Some(Store::of(&std::env::var_os("AUTOPILOT_TEST_DATA").map_or_else(std::env::temp_dir, PathBuf::from)))
}
