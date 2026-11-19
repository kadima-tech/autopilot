//! The record of which project vault files a worktree holds.
//!
//! The worker restores those files into a run's checkout and writes this
//! record into the worktree's own git dir, never the checkout. The platform's
//! staging and the pre-push check both read it, so a restored file cannot
//! reach a commit the platform makes or a branch it pushes.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::git::absolute_git_dir;

const STATE_FILE: &str = "autopilot-project-files.json";

/// One restored file: where it is, and the blob git would store for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedProjectFile {
    /// Relative to the worktree, `/`-separated.
    pub path: String,
    pub blob: String,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    files: Vec<RecordedProjectFile>,
}

async fn state_path(worktree: &Path) -> Option<PathBuf> {
    absolute_git_dir(worktree).await.ok().map(|dir| dir.join(STATE_FILE))
}

/// The vault files this worktree holds; empty when none were ever restored.
pub async fn recorded_project_files(worktree: &Path) -> Vec<RecordedProjectFile> {
    let Some(path) = state_path(worktree).await else { return Vec::new() };
    let Ok(raw) = tokio::fs::read(&path).await else { return Vec::new() };
    serde_json::from_slice::<State>(&raw).map(|state| state.files).unwrap_or_default()
}

/// Replace the record. An empty one removes the file.
pub async fn record_project_files(worktree: &Path, files: &[RecordedProjectFile]) -> anyhow::Result<()> {
    let path = state_path(worktree).await.ok_or_else(|| anyhow::anyhow!("the worktree has no git directory to record its project files in"))?;
    if files.is_empty() {
        let _ = tokio::fs::remove_file(&path).await;
        return Ok(());
    }
    tokio::fs::write(&path, serde_json::to_vec(&State { files: files.to_vec() })?).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
    }
    Ok(())
}
