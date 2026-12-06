//! One server per data directory. Port of `acquireDataDirLock` in
//! `apps/plugin-host/src/db/index.ts`, over the same `autopilot.lock` file, so a
//! TypeScript API and this server refuse each other too.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};

pub struct DataDirLock {
    path: PathBuf,
}

fn owner(path: &Path) -> Option<i32> {
    std::fs::read_to_string(path).ok()?.split_whitespace().next()?.parse().ok()
}

/// `kill(pid, 0)`: EPERM means it exists but belongs to someone else.
pub fn is_process_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

impl DataDirLock {
    pub fn acquire(dir: &Path) -> Result<DataDirLock> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join("autopilot.lock");
        let me = std::process::id() as i32;
        // Exclusive create, so two processes starting together cannot both
        // read a stale lock and both take it.
        for attempt in 0.. {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    writeln!(file, "{me} {}", chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ"))?;
                    break;
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists && attempt == 0 => {}
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    bail!("Another Autopilot process took {} while this one was starting.", path.display())
                }
                Err(err) => return Err(err).with_context(|| format!("creating {}", path.display())),
            }
            if let Some(pid) = owner(&path).filter(|&pid| pid > 0 && pid != me && is_process_alive(pid)) {
                bail!(
                    "Another Autopilot process (pid {pid}) is already using {}. Two processes over one database corrupt it — stop the other one first.",
                    dir.display()
                );
            }
            let _ = std::fs::remove_file(&path);
        }
        // A racer that judged the same stale lock may have removed ours;
        // whoever's pid is in the file after the dust settles owns it.
        std::thread::sleep(Duration::from_millis(150));
        if owner(&path) != Some(me) {
            bail!("Another Autopilot process took {} while this one was starting.", path.display());
        }
        Ok(DataDirLock { path })
    }
}

impl Drop for DataDirLock {
    fn drop(&mut self) {
        if owner(&self.path) == Some(std::process::id() as i32) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_owner_refuses_a_second_process_and_a_dead_one_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("autopilot.lock");
        // pid 1 is always alive (and not ours).
        std::fs::write(&lock, "1 2026-01-01T00:00:00.000Z\n").unwrap();
        let err = DataDirLock::acquire(dir.path()).err().unwrap().to_string();
        assert!(err.contains("pid 1"), "{err}");

        std::fs::write(&lock, "999999 stale\n").unwrap();
        let held = DataDirLock::acquire(dir.path()).unwrap();
        assert_eq!(owner(&lock), Some(std::process::id() as i32));
        drop(held);
        assert!(!lock.exists(), "released on drop");
    }
}
