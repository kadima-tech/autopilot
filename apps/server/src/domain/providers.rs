//! The forge registry, read side. Port of `providerForRemote`
//! (`apps/api/src/domain/providers/index.ts`) and `remoteHost`
//! (`providers/types.ts`). Forges are plugins that run in the TypeScript API;
//! which ones are in effect is read from `plugin_runtime`
//! (`plugins::plugins_in_effect`).

use std::sync::LazyLock;

use autopilot_contracts::views::ForgeInEffect;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::repo_manager::WriteError;
use crate::domain::worker_hub::{Answered, WorkerHub};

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
/// never stored: on this server's plugin host when it runs the run lifecycle,
/// else from the TypeScript API over the hub's link.
pub async fn forge_git_env(db: &PgPool, hub: Option<&WorkerHub>, remote_url: &str) -> Result<Vec<(String, String)>, WriteError> {
    let forges = crate::plugins::plugins_in_effect(db).await.map_err(|err| WriteError::Failed(err.to_string()))?.forges;
    if provider_for_remote(&forges, Some(remote_url), None) == LOCAL_PROVIDER {
        return Ok(Vec::new());
    }
    let Some(hub) = hub else { return Err(WriteError::Unlinked) };
    if let Some(context) = hub.run_context() {
        return match context.plugin_host.try_forge_git_env(remote_url).await {
            Ok(env) => Ok(env.into_iter().collect()),
            Err(err) => Err(WriteError::Failed(err.message)),
        };
    }
    match hub.ask(json!({ "type": "git-env", "remoteUrl": remote_url })).await {
        Ok(answer) => Ok(answer
            .get("env")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(name, value)| value.as_str().map(|value| (name.clone(), value.to_string())))
            .collect()),
        Err(err) if err.is::<Answered>() => Err(WriteError::Failed(err.to_string())),
        Err(_) => Err(WriteError::Unlinked),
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
