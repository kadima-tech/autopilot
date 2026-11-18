//! Paths as the probes compare them.

use std::path::PathBuf;

pub fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default())
}

/// Expand a leading `~` to the home directory.
pub fn expand_home(raw: &str) -> PathBuf {
    match raw.strip_prefix('~') {
        Some(rest) => PathBuf::from(format!("{}{rest}", home_dir().display())),
        None => PathBuf::from(raw),
    }
}

/// Path equality that ignores separators and trailing slashes, and case except on Linux.
pub fn same_path(a: &str, b: &str) -> bool {
    let normalize = |value: &str| {
        let slashed = value.replace('\\', "/");
        let trimmed = slashed.trim_end_matches('/').to_owned();
        if cfg!(target_os = "linux") {
            trimmed
        } else {
            trimmed.to_lowercase()
        }
    };
    normalize(a) == normalize(b)
}
