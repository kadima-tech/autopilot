//! macOS's temp cleaner can prune pglite-rs's unpacked runtime, with or without its `.extracted` mark; such a runtime is removed so it unpacks again.

use std::path::{Path, PathBuf};

const PREFIX: &str = "pglite-rs-runtime-";

const REQUIRED: [&str; 6] = [
    "bin/postgres",
    "bin/initdb",
    "share/postgresql/postgres.bki",
    "share/postgresql/postgresql.conf.sample",
    "share/postgresql/system_views.sql",
    "share/postgresql/information_schema.sql",
];

/// pglite-rs renames a finished unpack into place, so an unmarked folder with files in it is a pruned one the crate cannot replace.
pub fn is_pruned(runtime: &Path) -> bool {
    if runtime.join(".extracted").is_file() {
        REQUIRED.iter().any(|file| !runtime.join(file).is_file())
    } else {
        std::fs::read_dir(runtime).is_ok_and(|mut entries| entries.next().is_some())
    }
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

    #[test]
    fn an_unmarked_runtime_with_files_left_is_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        assert!(!is_pruned(&runtime), "a missing folder is the crate's to unpack");
        std::fs::create_dir_all(runtime.join("bin")).unwrap();
        assert!(is_pruned(&runtime), "the crate's rename cannot replace a folder with files in it");
    }
}
