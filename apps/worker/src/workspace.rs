//! Leases with the `git` workspace transport.
//!
//! The worker does not share the control plane's disk, so it keeps its own
//! clones and scratch directories. The repository comes from its forge
//! (`lease.git.forge`); only the workstream's own commits move over the
//! control plane's smart-HTTP endpoint.
//!
//! ```text
//! repos/<repoId>.git                    bare cache, one per repository
//! worktrees/<workstreamId>/home         the workstream's worktree (stable, so sessions resume)
//! scratch/<surface>/<chatId>/<turnId>   planning, breakout and design turns
//! ```

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::bail;
use autopilot_contracts::design_review::DesignHandoffReference;
use autopilot_contracts::git_access::{forge_git_access_env, ForgeGitAccess};
use autopilot_contracts::tools::LeaseToolGrant;
use autopilot_contracts::worker::AgentToolAccess;
use autopilot_contracts::worker_protocol::LeaseGit;
use autopilot_worker_kit::git::{commit_worktree_changes, git, git_with_env, normalize, resolve};
use autopilot_worker_kit::homes::remove_path;

#[derive(Clone)]
pub struct GitTransport {
    pub data_dir: PathBuf,
    /// The control plane's HTTP base, derived from the control URL.
    pub control_base: String,
}

/// `ws://host:3001/api/worker` → `http://host:3001`.
pub fn control_base_from_url(control_url: &str) -> String {
    let (scheme, rest) = control_url.split_once("://").unwrap_or(("http", control_url));
    let scheme = match scheme {
        "wss" => "https",
        "ws" => "http",
        other => other,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').map(|(host, path)| (host, format!("/{path}"))).unwrap_or((rest, String::new()));
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix("/api/worker").unwrap_or(path);
    format!("{scheme}://{host}{path}").trim_end_matches('/').to_owned()
}

/// A control-plane path (`/api/...`) resolved against this worker's base.
pub fn control_url(base: &str, value: &str) -> String {
    if value.starts_with('/') {
        format!("{base}{value}")
    } else {
        value.to_owned()
    }
}

/// Point a control-plane URL at the address this worker uses: tool URLs are
/// built from the control plane's own (often loopback) URL, and the path is
/// what identifies the endpoint.
pub fn rebase_control_url(base: &str, value: &str) -> String {
    let Some((_, rest)) = value.split_once("://") else { return value.to_owned() };
    let Some(slash) = rest.find('/') else { return value.to_owned() };
    let path = &rest[slash..];
    if !path.starts_with("/api/") {
        return value.to_owned();
    }
    let path = path.split('#').next().unwrap_or(path);
    format!("{base}{path}")
}

pub fn rebase_tools(base: &str, tools: Option<AgentToolAccess>) -> Option<AgentToolAccess> {
    let mut tools = tools?;
    let rebase = |value: &mut Option<String>| {
        if let Some(url) = value.as_mut().filter(|url| !url.is_empty()) {
            *url = rebase_control_url(base, url);
        }
    };
    rebase(&mut tools.open_change_url);
    rebase(&mut tools.planning_url);
    rebase(&mut tools.memory_url);
    rebase(&mut tools.approval_url);
    if !tools.image_url.is_empty() {
        tools.image_url = rebase_control_url(base, &tools.image_url);
    }
    Some(tools)
}

pub fn rebase_tool_grants(base: &str, grants: Vec<LeaseToolGrant>) -> Vec<LeaseToolGrant> {
    grants.into_iter().map(|grant| LeaseToolGrant { url: rebase_control_url(base, &grant.url), ..grant }).collect()
}

fn segment(value: &str) -> String {
    let mapped: String = value.chars().map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') { ch } else { '-' }).collect();
    let stripped = mapped.trim_start_matches('.');
    let lead = if stripped.len() != mapped.len() { format!("_{stripped}") } else { mapped.clone() };
    let cut: String = lead.chars().take(120).collect();
    if cut.is_empty() {
        "_".into()
    } else {
        cut
    }
}

pub fn scratch_path(config: &GitTransport, surface: &str, chat_id: &str, turn_id: &str) -> PathBuf {
    config.data_dir.join("scratch").join(segment(surface)).join(segment(chat_id)).join(segment(turn_id))
}

fn repo_cache_path(config: &GitTransport, repo_id: &str) -> PathBuf {
    config.data_dir.join("repos").join(format!("{}.git", segment(repo_id)))
}

fn workstream_path(config: &GitTransport, workstream_id: &str) -> PathBuf {
    config.data_dir.join("worktrees").join(segment(workstream_id))
}

fn auth_header(token: &str) -> String {
    format!("Authorization: Bearer {token}")
}

async fn is_repository(dir: &Path) -> bool {
    dir.exists() && git(dir, &["rev-parse", "--git-dir"]).await.is_ok()
}

/// Environment for a fetch from the forge: its credential, and never an interactive prompt.
fn forge_fetch_env(access: Option<&ForgeGitAccess>) -> Vec<(String, String)> {
    let mut env = vec![("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())];
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        env.push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
    }
    if let Some(access) = access {
        let own: Vec<(String, String)> = std::env::vars().collect();
        env.extend(forge_git_access_env(access, own.iter().map(|(k, v)| (k.as_str(), v.as_str()))));
    }
    env
}

/// Fetch the workstream and put its worktree on the branch, at the lease's
/// head, clean.
///
/// The base branch (and nearly every object) comes from the forge; the
/// control plane serves only the workstream's own commits. When the forge
/// cannot be reached the base comes from the control plane's mirror, and
/// `on_forge_fallback` is told why. The base lands as
/// `refs/remotes/origin/<base>` and the remote maps only that namespace, so
/// an agent's own `git fetch origin <base>` cannot replace it with an older one.
pub async fn prepare_git_worktree(
    config: &GitTransport,
    workstream_id: &str,
    lease: &LeaseGit,
    base_branch: &str,
    forge_access: Option<&ForgeGitAccess>,
    on_forge_fallback: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<PathBuf> {
    let repo = repo_cache_path(config, &lease.repo_id);
    let worktree = workstream_path(config, workstream_id).join("home");
    let url = control_url(&config.control_base, &lease.url);

    if !is_repository(&repo).await {
        remove_path(&repo).await;
        tokio::fs::create_dir_all(&repo).await?;
        git(&repo, &["init", "--quiet", "--bare"]).await?;
    }
    git(&repo, &["config", "--replace-all", "remote.origin.url", &url]).await?;
    git(&repo, &["config", "--replace-all", "remote.origin.fetch", "+refs/remotes/origin/*:refs/remotes/origin/*"]).await?;
    // Harness sandboxes may write objects and refs but not the repository root.
    git(&repo, &["config", "gc.auto", "0"]).await?;
    git(&repo, &["config", "core.repositoryformatversion", "1"]).await?;
    git(&repo, &["config", "extensions.worktreeConfig", "true"]).await?;
    // With per-worktree config, `core.bare` must live in config.worktree.
    let worktree_config = repo.join("config.worktree").display().to_string();
    git(&repo, &["config", "--file", &worktree_config, "core.bare", "true"]).await?;
    let shared_config = repo.join("config").display().to_string();
    let _ = git(&repo, &["config", "--file", &shared_config, "--unset-all", "core.bare"]).await;
    let exclude = repo.join("info").join("exclude");
    let excluded = tokio::fs::read_to_string(&exclude).await.unwrap_or_default();
    if !excluded.split('\n').any(|line| line == ".autopilot/") {
        tokio::fs::create_dir_all(repo.join("info")).await?;
        let lead = if !excluded.is_empty() && !excluded.ends_with('\n') { "\n" } else { "" };
        tokio::fs::write(&exclude, format!("{excluded}{lead}.autopilot/\n")).await?;
    }

    let wants_base = !base_branch.is_empty() && base_branch != lease.branch;
    let mut base_from_forge = false;
    if let (Some(forge), true) = (lease.forge.as_ref(), wants_base) {
        let refspec = format!("+refs/heads/{base_branch}:refs/remotes/origin/{base_branch}");
        match git_with_env(&repo, &forge_fetch_env(forge_access), &["fetch", "--quiet", "--no-tags", &forge.url, &refspec]).await {
            Ok(_) => base_from_forge = true,
            Err(err) => {
                let detail = if err.output.stderr.trim().is_empty() { err.to_string() } else { err.output.stderr.clone() };
                let lines: Vec<&str> = detail.trim().split('\n').filter(|l| !l.is_empty()).collect();
                on_forge_fallback(&lines[lines.len().saturating_sub(2)..].join(" "));
            }
        }
    }

    let mut refspecs = vec![format!("+refs/heads/{}:refs/remotes/origin/{}", lease.branch, lease.branch)];
    if let (false, Some(base_ref), true) = (base_from_forge, lease.base_ref.as_ref(), wants_base) {
        refspecs.push(format!("+{base_ref}:refs/remotes/origin/{base_branch}"));
    }
    let header = format!("http.extraHeader={}", auth_header(&lease.token));
    let mut fetch = vec!["-c", &header, "fetch", "--quiet", "--no-tags", "origin"];
    fetch.extend(refspecs.iter().map(String::as_str));
    git(&repo, &fetch).await?;
    git(&repo, &["cat-file", "-e", &format!("{}^{{commit}}", lease.head_sha)]).await?;

    let mut start = lease.head_sha.clone();
    let worktree_str = worktree.display().to_string();
    if !is_repository(&worktree).await {
        remove_path(&worktree).await;
        git(&repo, &["worktree", "prune"]).await?;
        if let Some(parent) = worktree.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        git(&repo, &["worktree", "add", "--quiet", "--force", "-B", &lease.branch, &worktree_str, &lease.head_sha]).await?;
    } else {
        if lease.keep.is_some() {
            if let Some(kept) = kept_head(&worktree, lease).await {
                start = kept;
            }
        }
        git(&worktree, &["checkout", "--quiet", "--force", "-B", &lease.branch, &start]).await?;
    }
    git(&worktree, &["reset", "--quiet", "--hard", &start]).await?;
    // Ignored paths (the .autopilot scratch area) survive.
    git(&worktree, &["clean", "-fd", "--quiet"]).await?;
    // Per worktree, so concurrent workstreams each push with their own token.
    git(&worktree, &["config", "--worktree", "--replace-all", "http.extraHeader", &auth_header(&lease.token)]).await?;
    Ok(worktree)
}

/// Remove the worktrees kept for archived workstreams, skipping `busy` ones.
/// The bare repository cache stays. Returns the workstreams removed.
pub async fn release_git_worktrees(config: &GitTransport, workstream_ids: &[String], busy: &HashSet<String>) -> Vec<String> {
    let mut released = Vec::new();
    for id in workstream_ids {
        if busy.contains(id) {
            continue;
        }
        let root = workstream_path(config, id);
        if !root.exists() {
            continue;
        }
        let home = root.join("home");
        let mut repo: Option<PathBuf> = None;
        if is_repository(&home).await {
            repo = git(&home, &["rev-parse", "--git-common-dir"]).await.ok().filter(|c| !c.is_empty()).map(|common| resolve(&home, &common));
        }
        let home_str = home.display().to_string();
        if let Some(repo) = repo.as_ref() {
            let _ = git(repo, &["worktree", "remove", "--force", &home_str]).await;
        }
        remove_path(&root).await;
        if let Some(repo) = repo.as_ref() {
            let _ = git(repo, &["worktree", "prune"]).await;
        }
        released.push(id.clone());
    }
    released
}

/// Where a retry starts after an interrupted attempt: the worktree's own
/// HEAD, after committing its leftovers, when that builds on the lease's head
/// on the lease's branch. `None` (start from the lease's head) otherwise.
async fn kept_head(worktree: &Path, lease: &LeaseGit) -> Option<String> {
    if git(worktree, &["rev-parse", "--abbrev-ref", "HEAD"]).await.ok()? != lease.branch {
        return None;
    }
    let head = git(worktree, &["rev-parse", "HEAD"]).await.ok()?;
    git(worktree, &["merge-base", "--is-ancestor", &lease.head_sha, &head]).await.ok()?;
    if git(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).await.is_ok_and(|m| !m.is_empty()) {
        return None;
    }
    if !git(worktree, &["ls-files", "--unmerged"]).await.ok()?.is_empty() {
        return None;
    }
    commit_worktree_changes(worktree, lease.keep.as_deref()?).await.ok()?;
    git(worktree, &["rev-parse", "HEAD"]).await.ok()
}

/// Push the worktree's HEAD to the lease's push ref and return it. With
/// `keep_partial`, uncommitted work is committed first.
pub async fn push_git_worktree(worktree: &Path, lease: &LeaseGit, keep_partial: Option<&str>) -> anyhow::Result<String> {
    if let Some(subject) = keep_partial {
        let _ = commit_worktree_changes(worktree, &autopilot_contracts::js::truncate(subject, 120)).await;
    }
    let head = git(worktree, &["rev-parse", "HEAD"]).await?;
    if head == lease.head_sha {
        return Ok(head);
    }
    git(worktree, &["push", "--quiet", "--force", "origin", &format!("HEAD:{}", lease.push_ref)]).await?;
    Ok(head)
}

/// Write a pinned design the control plane sent inline, read-only, and point
/// the reference at the copy.
pub async fn materialise_design(worktree: &Path, design: Option<DesignHandoffReference>) -> anyhow::Result<Option<DesignHandoffReference>> {
    let Some(mut design) = design else { return Ok(None) };
    let (Some(body), Some(relative)) = (design.body.clone(), design.relative_path.clone()) else { return Ok(Some(design)) };
    if body.is_empty() || relative.is_empty() {
        return Ok(Some(design));
    }
    let root = normalize(worktree);
    let file = normalize(&worktree.join(&relative));
    if !file.starts_with(&root) || file == root {
        bail!("the pinned design's path leaves the worktree");
    }
    if let Some(parent) = file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    remove_path(&file).await;
    tokio::fs::write(&file, body).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).await;
    }
    design.body = None;
    design.path = file.display().to_string();
    Ok(Some(design))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_base_comes_from_the_worker_url() {
        assert_eq!(control_base_from_url("ws://127.0.0.1:3001/api/worker"), "http://127.0.0.1:3001");
        assert_eq!(control_base_from_url("wss://host/prefix/api/worker/?x=1"), "https://host/prefix");
    }

    #[test]
    fn tool_urls_follow_the_address_this_worker_uses() {
        assert_eq!(rebase_control_url("https://ctl", "http://127.0.0.1:3001/api/tools/x?y=1"), "https://ctl/api/tools/x?y=1");
        assert_eq!(rebase_control_url("https://ctl", "https://elsewhere/hook"), "https://elsewhere/hook");
        assert_eq!(control_url("https://ctl", "/api/git/r"), "https://ctl/api/git/r");
    }

    #[test]
    fn path_segments_are_safe() {
        assert_eq!(segment("ws/../x"), "ws-..-x");
        assert_eq!(segment("..hidden"), "_hidden");
        assert_eq!(segment(""), "_");
    }
}
