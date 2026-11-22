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

/// What separates the entries of `PATH` on this OS: `;` on Windows, where a
/// drive letter (`C:\…`) already holds a `:`, and `:` elsewhere.
pub const PATH_LIST_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// The non-empty entries of a `PATH`-style list.
pub fn split_path_list(list: &str) -> impl Iterator<Item = &str> {
    list.split(PATH_LIST_SEPARATOR).filter(|dir| !dir.is_empty())
}

/// A `PATH`-style list of `dirs`, each once, in the order first given.
pub fn join_path_list<I, S>(dirs: I) -> String
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut unique: Vec<String> = Vec::new();
    for dir in dirs.into_iter().map(Into::into) {
        if !dir.is_empty() && !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    unique.join(&PATH_LIST_SEPARATOR.to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_lists_use_the_platform_separator_and_keep_each_entry_once() {
        let sep = PATH_LIST_SEPARATOR;
        let list = join_path_list(["/a", "", "/b", "/a"]);
        assert_eq!(list, format!("/a{sep}/b"));
        assert_eq!(split_path_list(&format!("{sep}/a{sep}{sep}/b")).collect::<Vec<_>>(), ["/a", "/b"]);
        if cfg!(windows) {
            // A drive letter is part of the entry, not a separator.
            assert_eq!(split_path_list(r"C:\Windows;C:\Program Files\Git\cmd").collect::<Vec<_>>(), [r"C:\Windows", r"C:\Program Files\Git\cmd"]);
        }
    }
}
