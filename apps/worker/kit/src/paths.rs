
use std::path::PathBuf;

pub fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default())
}

pub fn expand_home(raw: &str) -> PathBuf {
    match raw.strip_prefix('~') {
        Some(rest) => PathBuf::from(format!("{}{rest}", home_dir().display())),
        None => PathBuf::from(raw),
    }
}

pub const PATH_LIST_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

pub fn split_path_list(list: &str) -> impl Iterator<Item = &str> {
    list.split(PATH_LIST_SEPARATOR).filter(|dir| !dir.is_empty())
}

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

/// Ignores separators and trailing slashes, and case except on Linux.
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
            assert_eq!(split_path_list(r"C:\Windows;C:\Program Files\Git\cmd").collect::<Vec<_>>(), [r"C:\Windows", r"C:\Program Files\Git\cmd"]);
        }
    }
}
