//! Materialise an imported harness profile for one run.
//!
//! The control plane ships the snapshot with the lease; the worker decides
//! where it lives: inside the run's git dir, so it is writable, never
//! committed, reclaimed with the worktree, and two concurrent runs can use
//! different configs without touching each other.

use std::path::Path;

use anyhow::bail;
use autopilot_contracts::harness_credentials::{looks_like_refresh_token_login, refresh_token_login_file, REFRESH_TOKEN_REFUSAL};
use autopilot_contracts::worker::LeaseProfile;

use crate::env::Env;
use crate::git::normalize;
use crate::homes::run_dir;

/// Write the profile's files and return the environment that points the
/// harness at them.
pub async fn apply_profile(worktree: &Path, profile: &LeaseProfile, scratch: bool) -> anyhow::Result<Env> {
    let root = run_dir(worktree, scratch).await?.join("autopilot").join("harness-config");
    let dir = match profile.subdir.as_deref() {
        Some(subdir) if !subdir.is_empty() => root.join(subdir),
        _ => root.clone(),
    };
    // Created even without files: a settings-only profile still points the harness at it.
    tokio::fs::create_dir_all(&dir).await?;
    let base = normalize(&dir);
    for (rel, content) in &profile.files {
        // The import boundary drops credential files, but a snapshot is data
        // from the control plane: refuse a refresh-token login again here.
        if refresh_token_login_file(rel).is_some() || looks_like_refresh_token_login(content) {
            bail!("{REFRESH_TOKEN_REFUSAL} (refused {rel})");
        }
        // Keep writes inside the config dir even if a path tries to climb out.
        let target = normalize(&dir.join(rel));
        if target != base && !target.starts_with(&base) {
            continue;
        }
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&target, content).await?;
    }
    let mut env = Env::new();
    if let Some(variable) = profile.config_dir_env.as_deref().filter(|v| !v.is_empty()) {
        // A nested layout (XDG_CONFIG_HOME/opencode) is pointed at the parent.
        let nested = profile.subdir.as_deref().is_some_and(|s| !s.is_empty());
        env.insert(variable.to_owned(), if nested { root } else { dir }.display().to_string());
    }
    Ok(env)
}
