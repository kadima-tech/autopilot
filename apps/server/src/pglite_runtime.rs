//! Postgres as pglite-rs unpacks it: one folder in the temporary directory that every server and test run on the computer uses.
//! macOS deletes files there that were not read for three days, and the unpacked ones carry the months-old dates of their archive.

use std::ffi::CString;
use std::fs::File;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use pglite::{MultiProcessOptions, PGlite};
use tokio::task::JoinHandle;

const PREFIX: &str = "pglite-rs-runtime-";

/// Well within the three days after which macOS deletes a file.
const KEEP_EVERY: Duration = Duration::from_secs(12 * 60 * 60);

const REQUIRED: [&str; 7] = [
    ".extracted",
    "bin/postgres",
    "bin/initdb",
    "share/postgresql/postgres.bki",
    "share/postgresql/postgresql.conf.sample",
    "share/postgresql/system_views.sql",
    "share/postgresql/information_schema.sql",
];

/// Looks for files first: a finished unpack is renamed into place, so what is missing after that was deleted.
pub fn is_pruned(runtime: &Path) -> bool {
    std::fs::read_dir(runtime).is_ok_and(|mut entries| entries.next().is_some()) && REQUIRED.iter().any(|file| !runtime.join(file).is_file())
}

/// Runtime folder names carry an archive fingerprint only pglite-rs knows, so every one is checked.
fn candidates() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("PGLITE_RUNTIME_DIR") {
        return vec![PathBuf::from(dir)];
    }
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(PREFIX) && !name.contains(".staging-"))
        })
        .collect()
}

/// Several processes find the same pruned runtime at once; only the first may remove it, or a later one takes the new one away.
fn remove_pruned(runtime: &Path) -> std::io::Result<()> {
    if !is_pruned(runtime) {
        return Ok(());
    }
    let name = runtime.file_name().unwrap_or_default().to_string_lossy();
    let lock = File::create(runtime.with_file_name(format!("removing-{name}.lock")))?;
    lock.lock()?;
    if !is_pruned(runtime) {
        return Ok(());
    }
    eprintln!("[server] the database runtime in {} is incomplete; unpacking it again", runtime.display());
    let aside = runtime.with_file_name(format!("removing-{name}-{}", std::process::id()));
    std::fs::rename(runtime, &aside)?;
    std::fs::remove_dir_all(aside)
}

fn mark_read(folder: &Path, now: SystemTime) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            mark_read(&entry.path(), now)?;
        } else if metadata.accessed()? + KEEP_EVERY < now {
            touch_accessed(&entry.path())?;
        }
    }
    Ok(())
}

/// A symbolic link has times of its own, which opening it would not reach.
fn touch_accessed(path: &Path) -> std::io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let times = [libc::UTIME_NOW, libc::UTIME_OMIT].map(|tv_nsec| libc::timespec { tv_sec: 0, tv_nsec });
    // SAFETY: `path` ends in a NUL and `times` holds the two values the call reads.
    match unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

fn keep() {
    for runtime in candidates() {
        if let Err(err) = mark_read(&runtime, SystemTime::now()) {
            eprintln!("[server] could not keep the database runtime in {} from being cleaned up: {err}", runtime.display());
        }
    }
}

pub async fn open(dir: impl AsRef<Path>, options: MultiProcessOptions) -> Result<PGlite, pglite::Error> {
    for runtime in candidates() {
        if let Err(err) = remove_pruned(&runtime) {
            eprintln!("[server] could not remove {}: {err}", runtime.display());
        }
    }
    keep();
    let engine = PGlite::open_multi_process(dir, options).await;
    keep();
    engine
}

/// Postgres reads files of its runtime for as long as it runs.
pub fn keep_while_running() -> JoinHandle<()> {
    tokio::spawn(async {
        loop {
            tokio::time::sleep(KEEP_EVERY).await;
            let _ = tokio::task::spawn_blocking(keep).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use std::fs::FileTimes;

    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    fn unpack(runtime: &Path) {
        for file in REQUIRED {
            let path = runtime.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
            let long_ago = SystemTime::now() - DAY * 200;
            File::open(path).unwrap().set_times(FileTimes::new().set_accessed(long_ago).set_modified(long_ago)).unwrap();
        }
    }

    #[test]
    fn a_runtime_missing_a_required_file_is_pruned() {
        let dir = tempfile::tempdir().unwrap();
        for file in REQUIRED {
            let runtime = dir.path().join(file.replace('/', "-"));
            assert!(!is_pruned(&runtime), "a missing folder is the crate's to unpack");
            std::fs::create_dir(&runtime).unwrap();
            assert!(!is_pruned(&runtime), "an empty folder is the crate's to fill");
            unpack(&runtime);
            assert!(!is_pruned(&runtime));
            std::fs::remove_file(runtime.join(file)).unwrap();
            assert!(is_pruned(&runtime), "without {file}");
        }
    }

    #[test]
    fn only_a_pruned_runtime_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        unpack(&runtime);
        remove_pruned(&runtime).unwrap();
        assert!(runtime.join("bin/postgres").is_file());
        std::fs::remove_file(runtime.join("bin/postgres")).unwrap();
        remove_pruned(&runtime).unwrap();
        assert!(!runtime.exists());
    }

    #[test]
    fn who_waited_to_remove_a_pruned_runtime_spares_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        std::fs::create_dir_all(runtime.join("bin")).unwrap();
        let lock = File::create(dir.path().join("removing-runtime.lock")).unwrap();
        lock.lock().unwrap();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| remove_pruned(&runtime));
            std::thread::sleep(Duration::from_millis(200));
            unpack(&runtime);
            drop(lock);
            waiting.join().unwrap().unwrap();
        });
        assert!(!is_pruned(&runtime) && runtime.join("bin/postgres").is_file());
    }

    #[test]
    fn a_kept_runtime_was_just_read_as_far_as_the_cleaner_can_tell() {
        let dir = tempfile::tempdir().unwrap();
        unpack(dir.path());
        let link = dir.path().join("lib.so");
        std::os::unix::fs::symlink("bin/postgres", &link).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        mark_read(dir.path(), SystemTime::now() + DAY * 3).unwrap();
        for file in REQUIRED {
            let metadata = dir.path().join(file).metadata().unwrap();
            assert!(metadata.accessed().unwrap().elapsed().unwrap() < DAY, "{file}");
            assert!(metadata.modified().unwrap().elapsed().unwrap() > DAY * 100, "{file} is unchanged");
        }
        let made = link.symlink_metadata().unwrap();
        assert!(made.accessed().unwrap() > made.modified().unwrap(), "the link itself is marked");
    }
}
