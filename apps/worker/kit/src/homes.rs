//! Where a harness keeps its state for a run.
//!
//! None of them get the user's home: concurrent runs would share one
//! database, and a read-only home (sandbox, container, managed machine) makes
//! them die on startup. Git dirs are always writable when the worktree is,
//! are never committed, and are reclaimed with the worktree.

use std::path::{Path, PathBuf};

use crate::context::AdapterContext;
use crate::git::{absolute_git_dir, common_git_dir};

/// A harness home that survives across the runs of one workstream.
///
/// Harness sessions live in their own state directories, so a per-run home
/// would make the conversation unrecoverable by the next turn. It is anchored
/// on the *common* git dir so every run worktree of the workstream resolves to
/// the same place.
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

/// A writable home inside the run's git dir.
pub async fn state_home(worktree: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let home = absolute_git_dir(worktree).await?.join("autopilot").join(name);
    tokio::fs::create_dir_all(&home).await?;
    Ok(home)
}

/// The directory a run writes its own platform files to (tools, imported
/// config): the git dir, or `.autopilot` in a scratch directory.
pub async fn run_dir(ctx_worktree: &Path, scratch: bool) -> anyhow::Result<PathBuf> {
    if scratch {
        Ok(ctx_worktree.join(".autopilot"))
    } else {
        Ok(absolute_git_dir(ctx_worktree).await?)
    }
}

/// A credential or config file linked into a harness home.
#[derive(Debug, Clone)]
pub struct Link {
    pub from: PathBuf,
    /// The name inside the home; the source's own name when `None`.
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

/// A per-run home for a harness, with credential files linked back to the
/// user's real home: the harness sees its own state and the user's login, and
/// a token refresh still writes through to the original.
pub async fn isolated_home(ctx: &AdapterContext, name: &str, links: &[Link]) -> anyhow::Result<(PathBuf, Vec<String>)> {
    let home = session_home(ctx, name).await?;
    let linked = link_into(&home, links).await?;
    Ok((home, linked))
}

/// Link credential files into a harness home (or a profile's config
/// directory, which would otherwise lose the user's login). Missing sources
/// are skipped; returns the names linked.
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

/// A symbolic link needs Developer Mode or an elevated process on Windows,
/// which a worker started at logon usually is not. A hard link needs neither
/// and still writes through to the user's file; a copy is the last resort
/// (the harness sees the login, but a refreshed token stays in the copy).
#[cfg(windows)]
async fn link_file_windows(from: &Path, target: &Path) {
    if tokio::fs::symlink_file(from, target).await.is_ok() || tokio::fs::hard_link(from, target).await.is_ok() {
        return;
    }
    let _ = tokio::fs::copy(from, target).await;
}

/// Remove a file, symlink or directory if it exists (`rm -rf`).
pub async fn remove_path(path: &Path) {
    let path = path.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || crate::tree::remove(&path)).await;
}
