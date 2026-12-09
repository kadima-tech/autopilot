//! One worker per data directory.
//!
//! Two workers on one data directory share its encrypted workspace mount, and
//! the one that stops first unmounts it under the other's running agents. The
//! lock is the operating system's (flock / LockFileEx), so a worker that
//! crashes releases it with its process.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

use anyhow::{anyhow, Context};

pub const LOCK_FILE: &str = "worker.lock";

/// Held for the worker's lifetime; dropping it (or exiting) releases the data directory.
pub struct InstanceLock {
    _file: File,
}

pub fn acquire(data_dir: &Path) -> anyhow::Result<InstanceLock> {
    std::fs::create_dir_all(data_dir).with_context(|| format!("could not create {}", data_dir.display()))?;
    let path = data_dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("could not open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(InstanceLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(anyhow!(
            "another worker is already running on {}; this one stops without touching its workspace. \
             Give a second worker its own DATA_DIR (or AUTOPILOT_WORKER_DATA_DIR) and RUNTIME_ID.",
            data_dir.display()
        )),
        Err(TryLockError::Error(err)) => Err(err).with_context(|| format!("could not lock {}", path.display())),
    }
}

#[cfg(test)]
impl InstanceLock {
    /// What a test hands code that needs the lock held, without the OS lock:
    /// tests that spawn processes meanwhile would briefly share a real one.
    pub fn held_by_test(data_dir: &Path) -> Self {
        std::fs::create_dir_all(data_dir).unwrap();
        InstanceLock { _file: OpenOptions::new().create(true).truncate(false).write(true).open(data_dir.join(LOCK_FILE)).unwrap() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_worker_on_the_same_data_directory_is_refused_until_the_first_stops() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path()).unwrap();
        let refused = acquire(dir.path()).err().expect("the second worker is refused");
        assert!(refused.to_string().contains("another worker is already running"), "{refused}");
        drop(first);
        // A process another test spawns at this moment shares the lock until
        // it execs, so allow it a moment to let go.
        let started = std::time::Instant::now();
        while let Err(err) = acquire(dir.path()) {
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "the data directory is free once the first worker stops: {err}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn workers_on_different_data_directories_do_not_block_each_other() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let _a = acquire(a.path()).unwrap();
        acquire(b.path()).unwrap();
    }
}
