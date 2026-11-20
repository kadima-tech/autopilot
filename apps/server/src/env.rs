//! The checkout's `.env`, loaded the same way on every launch path.
//!
//! Port of `apps/api/src/env.ts`. An exported variable always wins, except an
//! empty one: that is the shape Finder and launchd leave behind, not a
//! decision. The TypeScript API this server supervises inherits the result, so
//! both read the same values.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Parse the `KEY=VALUE` shape the dev supervisor accepts.
pub fn parse_env_file(contents: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for raw in contents.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let stripped = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
        let Some(eq) = stripped.find('=') else { continue };
        if eq == 0 {
            continue;
        }
        let key = stripped[..eq].trim();
        if !valid_key(key) {
            continue;
        }
        let mut value = stripped[eq + 1..].trim();
        if (value.starts_with('"') && value.ends_with('"')) || (value.starts_with('\'') && value.ends_with('\'')) {
            // A lone quote is both the opening and the closing one, as in JavaScript.
            value = value.get(1..value.len() - 1).unwrap_or("");
        }
        values.insert(key.to_string(), value.to_string());
    }
    values
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The keys of `contents` that `current` does not already decide.
pub fn values_to_apply(
    contents: &str,
    current: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    parse_env_file(contents)
        .into_iter()
        .filter(|(key, _)| current(key).is_none_or(|value| value.is_empty()))
        .collect()
}

/// The working directory's `.env` first, then the checkout root's.
pub fn env_file_candidates(cwd: &Path, repo_root: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = vec![cwd.join(".env")];
    if let Some(root) = repo_root {
        let file = root.join(".env");
        if !candidates.contains(&file) {
            candidates.push(file);
        }
    }
    candidates
}

/// Load every candidate, first file wins per key. Returns the first file that
/// supplied a value. Call before any other thread starts.
pub fn load_project_env(repo_root: Option<&Path>) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut first = None;
    for file in env_file_candidates(&cwd, repo_root) {
        let Ok(contents) = std::fs::read_to_string(&file) else { continue };
        let applied = values_to_apply(&contents, |key| std::env::var(key).ok());
        if applied.is_empty() {
            continue;
        }
        for (key, value) in applied {
            // SAFETY: called from `main` before the runtime or any thread starts.
            unsafe { std::env::set_var(key, value) };
        }
        first.get_or_insert(file);
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_shapes_the_dev_supervisor_accepts() {
        let parsed = parse_env_file(
            "# comment\n\nPORT=3002\nexport TOKEN = \"quoted value\"\nSINGLE='x'\n=nokey\n1BAD=x\nEMPTY=\r\nURL=a=b\n",
        );
        assert_eq!(parsed.get("PORT").map(String::as_str), Some("3002"));
        assert_eq!(parsed.get("TOKEN").map(String::as_str), Some("quoted value"));
        assert_eq!(parsed.get("SINGLE").map(String::as_str), Some("x"));
        assert_eq!(parsed.get("EMPTY").map(String::as_str), Some(""));
        assert_eq!(parsed.get("URL").map(String::as_str), Some("a=b"));
        assert!(!parsed.contains_key("1BAD"));
        assert_eq!(parsed.len(), 5);
    }

    #[test]
    fn an_exported_value_wins_unless_it_is_empty() {
        let applied = values_to_apply("A=file\nB=file\nC=file\n", |key| match key {
            "A" => Some("shell".into()),
            "B" => Some(String::new()),
            _ => None,
        });
        assert_eq!(applied, vec![("B".into(), "file".into()), ("C".into(), "file".into())]);
    }

    #[test]
    fn candidates_do_not_repeat_the_root() {
        let root = Path::new("/repo");
        assert_eq!(env_file_candidates(root, Some(root)), vec![PathBuf::from("/repo/.env")]);
        assert_eq!(
            env_file_candidates(Path::new("/repo/apps/server"), Some(root)),
            vec![PathBuf::from("/repo/apps/server/.env"), PathBuf::from("/repo/.env")]
        );
    }
}
