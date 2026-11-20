//! The embedded engine's unpacked runtime.
//!
//! `pglite-rs` unpacks PostgreSQL (binaries and share files) into the system
//! temp directory once, marks it `.extracted`, and trusts that mark from then
//! on. macOS's temp cleaner removes files it has not seen used for a few days
//! but can leave the mark, and initdb then fails with a missing
//! `postgres.bki`. A runtime marked complete but missing what PostgreSQL needs
//! to start is removed here, so the crate unpacks it again.

use std::path::{Path, PathBuf};

const PREFIX: &str = "pglite-rs-runtime-";

/// Files every start needs: the two binaries and the catalog sources initdb
/// reads. Any one missing means the cache was pruned.
const REQUIRED: [&str; 6] = [
    "bin/postgres",
    "bin/initdb",
    "share/postgresql/postgres.bki",
    "share/postgresql/postgresql.conf.sample",
    "share/postgresql/system_views.sql",
    "share/postgresql/information_schema.sql",
];

/// Whether a runtime directory claims to be complete but is not.
pub fn is_pruned(runtime: &Path) -> bool {
    runtime.join(".extracted").is_file() && REQUIRED.iter().any(|file| !runtime.join(file).is_file())
}

/// The runtimes `pglite-rs` may use: `PGLITE_RUNTIME_DIR`, or every one it
/// has unpacked into the temp directory (their names carry a version and a
/// fingerprint of the archive, which only the crate knows).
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

/// Remove every pruned runtime so the next open unpacks a whole one.
pub fn repair() {
    for runtime in candidates().into_iter().filter(|runtime| is_pruned(runtime)) {
        eprintln!("[server] the database runtime in {} is incomplete; unpacking it again", runtime.display());
        if let Err(err) = std::fs::remove_dir_all(&runtime) {
            eprintln!("[server] could not remove {}: {err}", runtime.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marked_runtime_missing_a_required_file_is_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path();
        assert!(!is_pruned(runtime), "an unmarked directory is the crate's to fill");
        std::fs::write(runtime.join(".extracted"), b"").unwrap();
        for file in REQUIRED {
            let path = runtime.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        assert!(!is_pruned(runtime));
        std::fs::remove_file(runtime.join("share/postgresql/postgres.bki")).unwrap();
        assert!(is_pruned(runtime));
    }
}
