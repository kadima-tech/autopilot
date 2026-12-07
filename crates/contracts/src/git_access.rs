//! A forge credential for git (`git-access.ts`): environment variables and
//! per-command git configuration, sealed to one runtime's key.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::harness_credentials::{open_sealed_value, seal_bytes_for_recipient, SealedBoxEnvelope};

/// The advisory lock both control-plane processes hold while writing a mirror; `$1` is the mirror's directory name.
pub const MIRROR_LOCK_KEY: &str = "hashtextextended('autopilot-mirror:' || $1, 0)";

/// The pre-receive hook of the git endpoint: only the lease's push ref may move, and nothing may be deleted.
pub fn git_pre_receive_hook() -> &'static str {
    crate::constants::text("GIT_PRE_RECEIVE_HOOK")
}

/// One git configuration entry passed through `GIT_CONFIG_KEY_<n>` / `GIT_CONFIG_VALUE_<n>`.
pub type GitConfigEntry = (String, String);

fn config_count<'a>(base: impl IntoIterator<Item = (&'a str, &'a str)>) -> usize {
    base.into_iter()
        .find(|(name, _)| *name == "GIT_CONFIG_COUNT")
        .map(|(_, value)| crate::js::parse_int(value))
        .filter(|count| count.is_finite() && *count > 0.0)
        .map(|count| count as usize)
        .unwrap_or(0)
}

/// Environment that adds `entries` to git's configuration for one command.
///
/// Entries go after any `GIT_CONFIG_*` entries `base` already holds, so a
/// caller's own per-command configuration is kept. The result holds only the
/// variables to add, not `base`.
pub fn git_config_env<'a>(entries: &[GitConfigEntry], base: impl IntoIterator<Item = (&'a str, &'a str)>) -> IndexMap<String, String> {
    let start = config_count(base);
    let mut env = IndexMap::new();
    env.insert("GIT_CONFIG_COUNT".to_owned(), (start + entries.len()).to_string());
    for (index, (key, value)) in entries.iter().enumerate() {
        env.insert(format!("GIT_CONFIG_KEY_{}", start + index), key.clone());
        env.insert(format!("GIT_CONFIG_VALUE_{}", start + index), value.clone());
    }
    env
}

/// Split an environment into its `GIT_CONFIG_*` entries, in order, and the
/// other variables, so the entries can be re-added after another process's own.
pub fn split_git_config_env(env: &IndexMap<String, String>) -> ForgeGitAccess {
    let mut rest = IndexMap::new();
    let mut indexed: Vec<(u64, GitConfigEntry)> = Vec::new();
    for (name, value) in env {
        if name == "GIT_CONFIG_COUNT" || name.starts_with("GIT_CONFIG_VALUE_") {
            continue;
        }
        match name.strip_prefix("GIT_CONFIG_KEY_").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            Some(index) => {
                let config_value = env.get(&format!("GIT_CONFIG_VALUE_{index}")).cloned().unwrap_or_default();
                indexed.push((index.parse().unwrap_or(u64::MAX), (value.clone(), config_value)));
            }
            None => {
                rest.insert(name.clone(), value.clone());
            }
        }
    }
    indexed.sort_by_key(|(index, _)| *index);
    ForgeGitAccess { env: rest, config: indexed.into_iter().map(|(_, entry)| entry).collect() }
}

/// What a worker needs to reach a forge with git: the forge's credential as
/// environment variables and git configuration (credential helpers, URL
/// rewrites). It travels sealed to the runtime's key (`LeaseGitForge::access`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeGitAccess {
    pub env: IndexMap<String, String>,
    pub config: Vec<GitConfigEntry>,
}

/// Seal a forge credential to one runtime public key; only that runtime can open it.
pub fn seal_forge_git_access(access: &ForgeGitAccess, recipient_public_key: &str) -> Result<SealedBoxEnvelope, String> {
    let json = serde_json::to_vec(access).map_err(|err| err.to_string())?;
    seal_bytes_for_recipient(&json, recipient_public_key, None)
}

/// Open a sealed forge credential with the runtime's secret key. Malformed
/// members are dropped, as the TypeScript reader does.
pub fn open_forge_git_access(envelope: &SealedBoxEnvelope, recipient_secret_key: &str) -> Result<ForgeGitAccess, String> {
    let bytes = open_sealed_value(envelope, recipient_secret_key)?;
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| "the forge credential is not JSON".to_owned())?;
    let env = parsed
        .get("env")
        .and_then(Value::as_object)
        .map(|env| env.iter().filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned()))).collect())
        .unwrap_or_default();
    let config = parsed
        .get("config")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let pair = entry.as_array()?;
                    Some((pair.first()?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ForgeGitAccess { env, config })
}

/// The environment a git command needs to use `access`, added after `base`'s own configuration.
pub fn forge_git_access_env<'a>(access: &ForgeGitAccess, base: impl IntoIterator<Item = (&'a str, &'a str)>) -> IndexMap<String, String> {
    let mut env = access.env.clone();
    env.extend(git_config_env(&access.config, base));
    env
}

/// A human name from a remote URL: `git@github.com:acme/notes.git` and
/// `https://github.com/acme/notes` both become "notes".
pub fn repository_name_from_remote(remote_url: Option<&str>) -> Option<String> {
    let raw = remote_url.unwrap_or_default().trim();
    if raw.is_empty() {
        return None;
    }
    let cleaned = raw.trim_end_matches('/');
    let cleaned = if cleaned.to_lowercase().ends_with(".git") { &cleaned[..cleaned.len() - 4] } else { cleaned };
    cleaned.split(['\\', '/', ':']).rfind(|part| !part.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness_credentials::sealed_box_public_key;

    fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn repository_names_come_from_remotes() {
        assert_eq!(repository_name_from_remote(Some("git@github.com:acme/notes.git")).as_deref(), Some("notes"));
        assert_eq!(repository_name_from_remote(Some("https://github.com/acme/notes/")).as_deref(), Some("notes"));
        assert_eq!(repository_name_from_remote(Some("  ")), None);
    }

    #[test]
    fn config_entries_go_after_the_existing_ones() {
        assert_eq!(
            git_config_env(&[("a.b".into(), "1".into())], []),
            map(&[("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "a.b"), ("GIT_CONFIG_VALUE_0", "1")])
        );
        assert_eq!(
            git_config_env(&[("a.b".into(), "1".into()), ("c.d".into(), String::new())], [("GIT_CONFIG_COUNT", "2")]),
            map(&[
                ("GIT_CONFIG_COUNT", "4"),
                ("GIT_CONFIG_KEY_2", "a.b"),
                ("GIT_CONFIG_VALUE_2", "1"),
                ("GIT_CONFIG_KEY_3", "c.d"),
                ("GIT_CONFIG_VALUE_3", ""),
            ])
        );
    }

    #[test]
    fn splitting_keeps_config_in_order_and_the_rest_apart() {
        let env = map(&[
            ("TOKEN", "t"),
            ("GIT_CONFIG_COUNT", "12"),
            ("GIT_CONFIG_KEY_11", "second"),
            ("GIT_CONFIG_VALUE_11", "2"),
            ("GIT_CONFIG_KEY_10", "first"),
            ("GIT_CONFIG_VALUE_10", "1"),
        ]);
        let split = split_git_config_env(&env);
        assert_eq!(split.env, map(&[("TOKEN", "t")]));
        assert_eq!(split.config, vec![("first".into(), "1".into()), ("second".into(), "2".into())]);
        assert_eq!(
            forge_git_access_env(&split, [("GIT_CONFIG_COUNT", "1")]),
            map(&[
                ("TOKEN", "t"),
                ("GIT_CONFIG_COUNT", "3"),
                ("GIT_CONFIG_KEY_1", "first"),
                ("GIT_CONFIG_VALUE_1", "1"),
                ("GIT_CONFIG_KEY_2", "second"),
                ("GIT_CONFIG_VALUE_2", "2"),
            ])
        );
    }

    #[test]
    fn a_forge_credential_opens_only_with_its_key() {
        use base64::Engine;
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let secret = engine.encode([7u8; 32]);
        let access = ForgeGitAccess { env: map(&[("TOKEN", "tok")]), config: vec![("credential.helper".into(), "x".into())] };
        let sealed = seal_forge_git_access(&access, &sealed_box_public_key(&[7u8; 32])).unwrap();
        assert!(!serde_json::to_string(&sealed).unwrap().contains("tok"));
        assert_eq!(open_forge_git_access(&sealed, &secret).unwrap(), access);
        assert!(open_forge_git_access(&sealed, &engine.encode([8u8; 32])).is_err());
    }
}
