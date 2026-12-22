use std::path::{Path, PathBuf};

use crate::context::AdapterContext;
use crate::git::{absolute_git_dir, common_git_dir};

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

/// The user's own config directory; when the run must not read the user's sign-in, a per-workstream directory linking every entry of it except the credential files.
pub async fn harness_home(ctx: &AdapterContext, name: &str, user_dir: &Path, credential_files: &[&str], isolate: bool) -> anyhow::Result<PathBuf> {
    if !isolate {
        return Ok(user_dir.to_path_buf());
    }
    let home = session_home(ctx, name).await?;
    for file in credential_files {
        remove_path(&home.join(file)).await;
    }
    let mut links = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(user_dir).await {
        while let Some(entry) = entries.next_entry().await? {
            let file = entry.file_name().to_string_lossy().into_owned();
            if !credential_files.contains(&file.as_str()) {
                links.push(Link::file(entry.path()));
            }
        }
    }
    link_into(&home, &links).await?;
    Ok(home)
}

pub async fn isolated_home(ctx: &AdapterContext, name: &str, links: &[Link]) -> anyhow::Result<(PathBuf, Vec<String>)> {
    let home = session_home(ctx, name).await?;
    let linked = link_into(&home, links).await?;
    Ok((home, linked))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_run_uses_the_users_own_home_and_an_overlay_leaves_out_only_the_sign_in() {
        let user = tempfile::tempdir().unwrap();
        for file in ["settings.json", "auth.json"] {
            std::fs::write(user.path().join(file), "{}").unwrap();
        }
        std::fs::create_dir_all(user.path().join("skills").join("review")).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let mut ctx = crate::testing::context(scratch.path());
        ctx.workspace_kind = autopilot_contracts::chat::ChatWorkspace::Scratch;
        assert_eq!(harness_home(&ctx, "codex-home", user.path(), &["auth.json"], false).await.unwrap(), user.path());
        let overlay = harness_home(&ctx, "codex-home", user.path(), &["auth.json"], true).await.unwrap();
        assert_ne!(overlay, user.path());
        assert!(overlay.join("settings.json").exists() && overlay.join("skills").join("review").is_dir(), "the user's config and skills come along");
        assert!(!overlay.join("auth.json").exists(), "the sign-in stays out");
        assert!(user.path().join("auth.json").exists());
    }
}
