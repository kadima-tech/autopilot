//! The forge registry, read side, and what every forge shares. Port of
//! `providerForRemote` (`apps/plugin-host/src/domain/providers/index.ts`) and
//! of `remoteHost`, `parseRepoSlug`, `unifiedPatch`, `refPath` and `execTool`
//! (`providers/types.ts`). Forges are plugins, native or in the plugin host;
//! which ones are in effect is read from `plugin_runtime`
//! (`plugins::plugins_in_effect`).

use std::sync::LazyLock;

use autopilot_contracts::views::ForgeInEffect;
use regex::Regex;
use sqlx::PgPool;

use crate::domain::repo_manager::WriteError;
use crate::domain::worker_hub::WorkerHub;

/// The platform's own fallback, for a repository no forge owns.
pub const LOCAL_PROVIDER: &str = "local";

/// The host of `git@host:owner/name` or of a URL (with its port, as `URL#host`).
pub fn remote_host(remote_url: Option<&str>) -> Option<String> {
    static SSH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^@]+@([^:]+):").unwrap());
    let remote_url = remote_url.filter(|url| !url.is_empty())?;
    if let Some(captures) = SSH.captures(remote_url) {
        return Some(captures[1].to_string());
    }
    let url = url::Url::parse(remote_url).ok()?;
    let host = url.host_str().filter(|host| !host.is_empty())?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// `parseRepoSlug`: `owner/name` of `git@host:owner/name(.git)` or of a URL's path.
pub fn parse_repo_slug(remote_url: Option<&str>) -> Option<String> {
    static SSH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^@]+@[^:]+:(.+)$").unwrap());
    let remote_url = remote_url.filter(|url| !url.is_empty())?;
    let trimmed = autopilot_contracts::js::trim(remote_url).trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    if let Some(captures) = SSH.captures(trimmed) {
        return Some(captures[1].to_string());
    }
    let url = url::Url::parse(trimmed).ok()?;
    let path = url.path().trim_start_matches('/');
    (!path.is_empty()).then(|| path.to_string())
}

/// One file of a forge's comparison: its paths and the hunks, without the file header (`ComparedFile`).
pub struct ComparedFile<'a> {
    pub path: &'a str,
    pub previous_path: Option<&'a str>,
    pub status: &'a str,
    pub hunks: &'a str,
}

/// `unifiedPatch`: a `git diff` style patch from per-file hunks, which is how forges return a comparison.
pub fn unified_patch(files: &[ComparedFile<'_>]) -> String {
    files
        .iter()
        .filter(|file| !autopilot_contracts::js::trim(file.hunks).is_empty())
        .map(|file| {
            let before = file.previous_path.filter(|path| !path.is_empty()).unwrap_or(file.path);
            let from = if file.status == "added" { "/dev/null".to_string() } else { format!("a/{before}") };
            let to = if file.status == "removed" { "/dev/null".to_string() } else { format!("b/{}", file.path) };
            let hunks = file.hunks.strip_suffix('\n').unwrap_or(file.hunks);
            format!("diff --git a/{before} b/{}\n--- {from}\n+++ {to}\n{hunks}", file.path)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `refPath`: a branch or sha as a URL path, keeping the slashes of `ws/name`.
pub fn ref_path(reference: &str) -> String {
    reference.split('/').map(crate::auth::encode_uri_component).collect::<Vec<_>>().join("/")
}

/// What a command a forge runs answered (`execTool`).
pub struct ToolOutput {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// `execTool`: run a CLI without a shell and never fail; a command that could
/// not start or ran out of time is `ok: false` with why in `stderr`.
pub async fn exec_tool(command: &str, args: &[&str], timeout: std::time::Duration, env: &[(String, String)]) -> ToolOutput {
    let mut child = tokio::process::Command::new(command);
    child.args(args).envs(env.iter().map(|(name, value)| (name, value))).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(timeout, child.output()).await {
        Ok(Ok(output)) => {
            let ok = output.status.success();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            let stderr = if stderr.is_empty() && !ok { format!("Command failed: {command} {}", args.join(" ")) } else { stderr };
            ToolOutput { ok, stdout: String::from_utf8_lossy(&output.stdout).into_owned(), stderr }
        }
        Ok(Err(error)) => ToolOutput { ok: false, stdout: String::new(), stderr: format!("spawn {command}: {error}") },
        Err(_) => ToolOutput { ok: false, stdout: String::new(), stderr: format!("{command} did not finish within {}s and was stopped", timeout.as_secs()) },
    }
}

/// A forge's `push`: `branch` of the repository at `repo_path` to `target` on `remote_url`, with git's credential in `env`.
pub async fn push_branch(repo_path: &str, branch: &str, remote_url: &str, target: &str, env: &[(String, String)]) -> Result<(), String> {
    let refspec = format!("{branch}:{target}");
    let result = exec_tool("git", &["-C", repo_path, "push", remote_url, &refspec], std::time::Duration::from_secs(120), env).await;
    if result.ok {
        return Ok(());
    }
    let output = if result.stderr.is_empty() { &result.stdout } else { &result.stderr };
    let lines: Vec<&str> = output.split('\n').filter(|line| !line.is_empty()).collect();
    Err(format!("git push failed: {}", lines[lines.len().saturating_sub(3)..].join(" ")))
}

/// The id of the provider that owns a remote: an explicit choice of a provider
/// in effect wins; otherwise the first forge whose host pattern matches, else
/// the local fallback.
pub fn provider_for_remote(forges: &[ForgeInEffect], remote_url: Option<&str>, explicit: Option<&str>) -> String {
    if let Some(explicit) = explicit.filter(|id| !id.is_empty()) {
        if explicit == LOCAL_PROVIDER || forges.iter().any(|forge| forge.id == explicit) {
            return explicit.to_string();
        }
    }
    let host = remote_host(remote_url).unwrap_or_default().to_lowercase();
    if host.is_empty() {
        return LOCAL_PROVIDER.to_string();
    }
    forges
        .iter()
        .find(|forge| forge.remote_hosts_containing.iter().any(|part| host.contains(part.as_str())))
        .map_or_else(|| LOCAL_PROVIDER.to_string(), |forge| forge.id.clone())
}

/// `forgeGitEnv`: what git needs to reach `remote_url`. The local fallback has
/// no credential; a forge's comes from its plugin, asked for each operation and
/// never stored, from the plugin host.
pub async fn forge_git_env(db: &PgPool, hub: Option<&WorkerHub>, remote_url: &str) -> Result<Vec<(String, String)>, WriteError> {
    let forges = crate::plugins::plugins_in_effect(db).await.map_err(|err| WriteError::Failed(err.to_string()))?.forges;
    if provider_for_remote(&forges, Some(remote_url), None) == LOCAL_PROVIDER {
        return Ok(Vec::new());
    }
    let Some(hub) = hub else { return Err(WriteError::Unlinked) };
    match hub.run_context().plugin_host.try_forge_git_env(remote_url).await {
        Ok(env) => Ok(env.into_iter().collect()),
        Err(err) => Err(WriteError::Failed(err.message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forges() -> Vec<ForgeInEffect> {
        vec![
            ForgeInEffect { id: "github".into(), label: "GitHub".into(), remote_hosts_containing: vec!["github".into()] },
            ForgeInEffect { id: "gitlab".into(), label: "GitLab".into(), remote_hosts_containing: vec!["gitlab".into()] },
        ]
    }

    #[test]
    fn hosts_are_read_from_scp_and_url_remotes() {
        assert_eq!(remote_host(Some("git@github.com:acme/web.git")).as_deref(), Some("github.com"));
        assert_eq!(remote_host(Some("https://gitlab.example.com:8443/acme/web")).as_deref(), Some("gitlab.example.com:8443"));
        assert_eq!(remote_host(Some("https://github.com:443/acme/web")).as_deref(), Some("github.com"));
        assert_eq!(remote_host(Some("/srv/git/web.git")), None);
        assert_eq!(remote_host(Some("file:///srv/git/web.git")), None);
        assert_eq!(remote_host(None), None);
    }

    #[test]
    fn a_remote_belongs_to_the_first_matching_forge_else_local() {
        let forges = forges();
        assert_eq!(provider_for_remote(&forges, Some("git@GitHub.com:acme/web.git"), None), "github");
        assert_eq!(provider_for_remote(&forges, Some("https://gitlab.acme.io/a/b"), None), "gitlab");
        assert_eq!(provider_for_remote(&forges, Some("https://example.com/a/b"), None), "local");
        assert_eq!(provider_for_remote(&forges, Some("https://github.com/a/b"), Some("gitlab")), "gitlab");
        assert_eq!(provider_for_remote(&forges, Some("https://github.com/a/b"), Some("local")), "local");
        assert_eq!(provider_for_remote(&forges, Some("https://github.com/a/b"), Some("bitbucket")), "github");
        assert_eq!(provider_for_remote(&[], Some("https://github.com/a/b"), None), "local");
    }
}
