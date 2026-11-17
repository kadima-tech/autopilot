//! Finding executables, and the ones detection proved work.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use autopilot_contracts::harness::{DetectedHarness, HarnessStatus};

use crate::paths::home_dir;

/// Whether `file` is an executable file.
pub fn is_executable(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(file).map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        file.is_file()
    }
}

/// Every installation of a binary, in PATH precedence order, then the usual
/// install locations a GUI-launched process's shorter PATH misses.
///
/// One name on PATH is not one install: a stale npm shim can shadow a working
/// Homebrew cask. Symlink chains that collapse to one file are listed once.
pub fn which_all(binary: &str, extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    if binary.contains(std::path::MAIN_SEPARATOR) {
        let path = PathBuf::from(binary);
        return if is_executable(&path) { vec![path] } else { Vec::new() };
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    if let Some(own) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
        dirs.push(own);
    }
    dirs.extend([PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), home_dir().join(".local/bin")]);
    dirs.extend(extra_dirs.iter().cloned());

    let mut found = Vec::new();
    let mut seen = Vec::new();
    for dir in dirs.into_iter().filter(|dir| !dir.as_os_str().is_empty()) {
        let candidate = dir.join(binary);
        if !is_executable(&candidate) {
            continue;
        }
        let real = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        found.push(candidate);
    }
    found
}

fn verified() -> &'static RwLock<HashMap<String, String>> {
    static VERIFIED: std::sync::LazyLock<RwLock<HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);
    &VERIFIED
}

/// Remember the executables detection proved work, per harness.
///
/// Adapters must not resolve a binary through PATH again: PATH can hold a
/// broken install that shadows the working one, and detection already picked
/// the one that answers `--version`.
pub fn record_verified_binaries(harnesses: &[DetectedHarness]) {
    let mut map = verified().write().unwrap_or_else(|poisoned| poisoned.into_inner());
    map.clear();
    for harness in harnesses {
        if let (HarnessStatus::Ready, Some(path)) = (harness.status, harness.path.as_ref()) {
            map.insert(harness.id.clone(), path.clone());
        }
    }
}

/// The binary to run for a harness: `AUTOPILOT_<ID>_BIN`, else the verified
/// one, else `fallback`.
pub fn harness_binary(harness_id: &str, fallback: &str) -> String {
    let variable = format!("AUTOPILOT_{}_BIN", harness_id.to_uppercase().replace('-', "_"));
    if let Some(value) = crate::env::raw_var(&variable) {
        return value;
    }
    verified().read().unwrap_or_else(|poisoned| poisoned.into_inner()).get(harness_id).cloned().unwrap_or_else(|| fallback.to_owned())
}
