//! Never the user's home: concurrent runs would share one database, and a read-only home makes harnesses die on startup.

use std::path::{Path, PathBuf};

use crate::context::AdapterContext;
use crate::git::{absolute_git_dir, common_git_dir};

/// Anchored on the common git dir so every run worktree of the workstream resolves to the same place.
pub async fn session_home(ctx: &AdapterContext, name: &str) -> anyhow::Result<PathBuf> {
    if ctx.is_scratch() {
        let dir = ctx.worktree.join(".autopilot").join(name);
        tokio::fs::create_dir_all(&dir).await?;
        return Ok(dir);
    }
    let common = common_git_dir(&ctx.worktree).await?;
    let scope: String = ctx
        .workstream_id
        .as_deref()
        .unwrap_or(&ctx.run_id)
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .collect();
    let dir = common.join("autopilot").join("workstreams").join(scope).join(name);
    tokio::fs::create_dir_all(&dir).await?;
    Ok(dir)
}

pub async fn state_home(worktree: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let home = absolute_git_dir(worktree).await?.join("autopilot").join(name);
    tokio::fs::create_dir_all(&home).await?;
    Ok(home)
}

pub async fn run_dir(ctx_worktree: &Path, scratch: bool) -> anyhow::Result<PathBuf> {
    if scratch {
        Ok(ctx_worktree.join(".autopilot"))
    } else {
        Ok(absolute_git_dir(ctx_worktree).await?)
    }
}

#[derive(Debug, Clone)]
pub struct Link {
    pub from: PathBuf,
    /// The source's own name when `None`.
    pub name: Option<String>,
}

impl Link {
    pub fn file(from: impl Into<PathBuf>) -> Self {
        Self { from: from.into(), name: None }
    }

    pub fn named(from: impl Into<PathBuf>, name: &str) -> Self {
        Self { from: from.into(), name: Some(name.to_owned()) }
    }
}

/// Credential files are linked back so a token refresh writes through to the original.
pub async fn isolated_home(ctx: &AdapterContext, name: &str, links: &[Link]) -> anyhow::Result<(PathBuf, Vec<String>)> {
    let home = session_home(ctx, name).await?;
    let linked = link_into(&home, links).await?;
    Ok((home, linked))
}

/// Missing sources are skipped.
pub async fn link_into(dir: &Path, links: &[Link]) -> anyhow::Result<Vec<String>> {
    tokio::fs::create_dir_all(dir).await?;
    let mut linked = Vec::new();
    for link in links {
        if link.from.as_os_str().is_empty() || !link.from.exists() {
            continue;
        }
        let name = link
            .name
            .clone()
            .or_else(|| link.from.file_name().map(|name| name.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let target = dir.join(&name);
        remove_path(&target).await;
        #[cfg(unix)]
        let _ = tokio::fs::symlink(&link.from, &target).await;
        #[cfg(windows)]
        link_file_windows(&link.from, &target).await;
        linked.push(name);
    }
    Ok(linked)
}

/// Symlinks need Developer Mode or elevation on Windows; a hard link needs neither and still writes through.
#[cfg(windows)]
async fn link_file_windows(from: &Path, target: &Path) {
    if tokio::fs::symlink_file(from, target).await.is_ok() || tokio::fs::hard_link(from, target).await.is_ok() {
        return;
    }
    let _ = tokio::fs::copy(from, target).await;
}

pub async fn remove_path(path: &Path) {
    let path = path.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || crate::tree::remove(&path)).await;
}
