//! Where an installed plugin's code lives, fetching it, and packaging its
//! worker half for workers. Port of `apps/plugin-host/src/plugins/source.ts`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use autopilot_contracts::workspace::{PluginManifest, PluginSource, PLUGIN_MANIFEST_FILE};
use base64::Engine;
use serde_json::{json, Value};

const PACKAGE_MAX_FILES: usize = 200;
const PACKAGE_MAX_BYTES: usize = 2 * 1024 * 1024;
const PACKAGE_SKIPS: &[&str] = &[".git", "node_modules", "target"];

/// `readPluginFiles`: a plugin's folder as files a worker writes out and
/// loads, base64, bounded so a plugin cannot make every worker download a
/// repository's worth of data. `skip` is one file left out, by its path in the folder.
pub fn read_plugin_files(dir: &Path, skip: Option<&str>) -> Result<Vec<Value>, String> {
    let skip = skip.map(|path| path.trim_start_matches("./").to_string());
    let walk_skip = skip.as_deref();
    fn walk(dir: &Path, relative: &str, skip: Option<&str>, files: &mut Vec<Value>, bytes: &mut usize) -> Result<(), String> {
        let mut entries = std::fs::read_dir(dir.join(relative)).and_then(Iterator::collect::<std::io::Result<Vec<_>>>).map_err(|err| err.to_string())?;
        // In name order, as Node's `readdir` (libuv's `scandir`) lists them.
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if PACKAGE_SKIPS.contains(&name.as_str()) {
                continue;
            }
            let child = if relative.is_empty() { name } else { format!("{relative}/{name}") };
            let kind = entry.file_type().map_err(|err| err.to_string())?;
            if kind.is_dir() {
                walk(dir, &child, skip, files, bytes)?;
            } else if kind.is_file() && skip != Some(child.as_str()) {
                let content = std::fs::read(dir.join(&child)).map_err(|err| err.to_string())?;
                *bytes += content.len();
                if files.len() >= PACKAGE_MAX_FILES || *bytes > PACKAGE_MAX_BYTES {
                    return Err(format!(
                        "Its folder is too large to send to workers (over {PACKAGE_MAX_FILES} files or {} MB)",
                        PACKAGE_MAX_BYTES / 1024 / 1024
                    ));
                }
                files.push(json!({ "path": child, "content": base64::engine::general_purpose::STANDARD.encode(&content) }));
            }
        }
        Ok(())
    }
    let (mut files, mut bytes) = (Vec::new(), 0);
    walk(dir, "", walk_skip, &mut files, &mut bytes)?;
    Ok(files)
}

/// A folder name for a revision: what git allows in a ref is wider than what is safe in a path.
fn safe(value: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    let cut: String = out.chars().take(120).collect();
    if cut.is_empty() {
        "rev".into()
    } else {
        cut
    }
}

/// `path.resolve`: absolute against the working directory, `.` and `..` folded.
pub fn resolve(path: &str) -> PathBuf {
    normalize(&std::env::current_dir().unwrap_or_default().join(path))
}

/// `path.resolve` of an absolute path, without touching the disk: `.` and `..` folded.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Where an installed plugin's code lives on the control plane.
pub fn plugin_dir(data_dir: &Path, id: &str, source: &PluginSource) -> Option<PathBuf> {
    match source.kind.as_str() {
        "path" => Some(resolve(source.path.as_deref().unwrap_or_default())),
        "git" => Some(data_dir.join("plugins").join(safe(id)).join(safe(source.rev.as_deref().unwrap_or_default()))),
        _ => None,
    }
}

async fn read_manifest(dir: &Path) -> Result<PluginManifest, String> {
    let unreadable = || format!("The source has no readable {PLUGIN_MANIFEST_FILE} at its root");
    let text = tokio::fs::read_to_string(dir.join(PLUGIN_MANIFEST_FILE)).await.map_err(|_| unreadable())?;
    let raw: Value = serde_json::from_str(&text).map_err(|_| unreadable())?;
    autopilot_contracts::parse::<PluginManifest>(&raw)
        .map_err(|err| format!("{PLUGIN_MANIFEST_FILE} is not a valid manifest: {}", err.message()))
}

async fn git(staging: &Path, args: &[&str]) -> Result<(), String> {
    let mut command = tokio::process::Command::new("git");
    command
        .args(args)
        .current_dir(staging)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", staging)
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(120), command.output())
        .await
        .map_err(|_| "Command timed out".to_string())?
        .map_err(|err| err.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("Command failed: git {}\n{}", args.join(" "), String::from_utf8_lossy(&output.stderr)))
    }
}

/// Fetch one revision of a git source into `dir`, without the control plane's
/// environment or credential helpers: a plugin source must be readable without credentials.
async fn fetch_git(url: &str, rev: &str, dir: &Path) -> Result<(), String> {
    let staging = PathBuf::from(format!("{}.fetching", dir.display()));
    let _ = tokio::fs::remove_dir_all(&staging).await;
    tokio::fs::create_dir_all(&staging).await.map_err(|err| err.to_string())?;
    let fetched = async {
        git(&staging, &["init", "--quiet"]).await?;
        git(&staging, &["fetch", "--quiet", "--depth", "1", url, rev]).await?;
        git(&staging, &["checkout", "--quiet", "FETCH_HEAD"]).await?;
        let _ = tokio::fs::remove_dir_all(staging.join(".git")).await;
        let _ = tokio::fs::remove_dir_all(dir).await;
        if let Some(parent) = dir.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|err| err.to_string())?;
        }
        tokio::fs::rename(&staging, dir).await.map_err(|err| err.to_string())
    }
    .await;
    if let Err(error) = fetched {
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let detail = error.lines().next().unwrap_or_default().to_string();
        return Err(format!("Could not fetch {url} at {rev}: {detail}"));
    }
    Ok(())
}

/// Make a source's code present on the control plane and read its manifest,
/// with its `source` replaced by the one it was fetched from.
pub async fn fetch_plugin(data_dir: &Path, source: &PluginSource) -> Result<PluginManifest, String> {
    let dir = match source.kind.as_str() {
        "path" => {
            let dir = resolve(source.path.as_deref().unwrap_or_default());
            if !dir.exists() {
                return Err(format!("There is no folder at {}", dir.display()));
            }
            dir
        }
        "git" => {
            let (url, rev) = (source.url.as_deref().unwrap_or_default(), source.rev.as_deref().unwrap_or_default());
            let holding = data_dir.join("plugins").join(".incoming").join(safe(&format!("{url}@{rev}")));
            fetch_git(url, rev, &holding).await?;
            let id = read_manifest(&holding).await?.id;
            let dir = plugin_dir(data_dir, &id, source).expect("a git source has a folder");
            let _ = tokio::fs::remove_dir_all(&dir).await;
            if let Some(parent) = dir.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|err| err.to_string())?;
            }
            tokio::fs::rename(&holding, &dir).await.map_err(|err| err.to_string())?;
            dir
        }
        other => return Err(format!("This Autopilot cannot fetch a plugin from a \"{other}\" source")),
    };
    Ok(PluginManifest { source: source.clone(), ..read_manifest(&dir).await? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revision_becomes_a_safe_folder_name() {
        assert_eq!(safe("v1.2.0"), "v1.2.0");
        assert_eq!(safe("feature/x y"), "feature_x_y");
        assert_eq!(safe("a//b"), "a_b");
        assert_eq!(safe(""), "rev");
    }

    #[test]
    fn a_git_plugin_lives_under_the_data_directory() {
        let source = PluginSource { kind: "git".into(), url: Some("https://x/y.git".into()), rev: Some("main".into()), path: None, rest: Default::default() };
        assert_eq!(plugin_dir(Path::new("/data"), "acme.kanban", &source), Some(PathBuf::from("/data/plugins/acme.kanban/main")));
        let builtin = PluginSource { kind: "builtin".into(), url: None, rev: None, path: None, rest: Default::default() };
        assert_eq!(plugin_dir(Path::new("/data"), "x", &builtin), None);
    }
}
