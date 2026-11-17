//! Claude Code credentials, keyed by the config directory they belong to.
//!
//! A machine can hold several Claude logins (`~/.claude`, `~/.claude-work`,
//! …). Reading the wrong one attributes one account's plan to another and
//! signs a run in as the wrong person. macOS stores each config directory
//! under its own keychain service (`Claude Code-credentials-<sha256(dir)[:8]>`)
//! while the default `~/.claude` keeps the bare name; other platforms use
//! `<dir>/.credentials.json`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::json::{num, text};
use autopilot_worker_kit::paths::{home_dir, same_path};
use autopilot_worker_kit::Env;
use serde_json::Value;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

const MAX_CREDENTIAL_BYTES: u64 = 2 * 1024 * 1024;
const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";

pub fn default_config_dir() -> PathBuf {
    home_dir().join(".claude")
}

fn is_default(dir: &Path) -> bool {
    same_path(&dir.display().to_string(), &default_config_dir().display().to_string())
}

fn absolute(path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        autopilot_worker_kit::git::normalize(path)
    } else {
        autopilot_worker_kit::git::normalize(&std::env::current_dir().unwrap_or_default().join(path))
    }
}

/// The config directory whose sign-in the runtime itself runs under.
///
/// Claude Code reads credentials from `CLAUDE_SECURESTORAGE_CONFIG_DIR` first
/// and only then from `CLAUDE_CONFIG_DIR`. An empty override is meaningful: it
/// pins the default store even when `CLAUDE_CONFIG_DIR` points elsewhere.
pub fn ambient_config_dir() -> PathBuf {
    if let Ok(secure) = std::env::var("CLAUDE_SECURESTORAGE_CONFIG_DIR") {
        return if secure.is_empty() { default_config_dir() } else { absolute(&secure) };
    }
    match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(configured) if !configured.is_empty() => absolute(&configured),
        _ => default_config_dir(),
    }
}

/// The secure-store override for one config directory: empty for the
/// default, because naming it explicitly selects a different, empty store.
fn secure_storage(dir: &Path) -> String {
    if is_default(dir) {
        String::new()
    } else {
        dir.display().to_string()
    }
}

/// The two config variables a Claude run needs: `CLAUDE_CONFIG_DIR` is the
/// per-run snapshot whose settings apply, `CLAUDE_SECURESTORAGE_CONFIG_DIR`
/// the account whose sign-in the run must use.
pub fn claude_run_config_env(config_dir: &Path, credential_source: &Path) -> Env {
    Env::from([
        ("CLAUDE_CONFIG_DIR".to_owned(), config_dir.display().to_string()),
        ("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_owned(), secure_storage(credential_source)),
    ])
}

/// `configEnv` for a config directory.
pub fn config_env(config_path: &Path) -> Env {
    Env::from([("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_owned(), secure_storage(config_path))])
}

/// A profile's source may be a single `.claude.json`; credential and app-state
/// lookups are directory-scoped, so a file resolves to its directory.
pub fn config_dir(path_or_file: &Path) -> PathBuf {
    let base = path_or_file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let parent = path_or_file.parent().map(Path::to_path_buf).unwrap_or_default();
    let looks_like_file = base == ".claude.json" || base.starts_with(".claude.json.") || base == ".credentials.json";
    if !looks_like_file {
        return path_or_file.to_path_buf();
    }
    // The default profile's app state is `~/.claude.json`, beside `~/.claude`.
    if base == ".claude.json" && same_path(&parent.display().to_string(), &home_dir().display().to_string()) {
        return default_config_dir();
    }
    parent
}

/// The macOS keychain service Claude Code uses for one config directory.
pub fn claude_keychain_service(dir: &Path) -> String {
    if is_default(dir) {
        return KEYCHAIN_SERVICE.to_owned();
    }
    let raw = dir.display().to_string().replace('\\', "/");
    let trimmed = raw.trim_end_matches('/');
    let normalized: String = if trimmed.is_empty() { raw.clone() } else { trimmed.to_owned() }.nfc().collect();
    let digest = Sha256::digest(normalized.as_bytes());
    let hex: String = digest.iter().take(4).map(|byte| format!("{byte:02x}")).collect();
    format!("{KEYCHAIN_SERVICE}-{hex}")
}

async fn find_generic_password(service: &str, account: Option<&str>) -> Option<String> {
    let mut args = vec!["find-generic-password", "-s", service];
    if let Some(account) = account {
        args.extend(["-a", account]);
    }
    args.push("-w");
    let out = command::output("security", &args, CommandOptions { timeout: Some(Duration::from_secs(3)), ..Default::default() }).await;
    let value = out.stdout.trim();
    (out.ok() && !value.is_empty()).then(|| value.to_owned())
}

fn has_claude_login(blob: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(blob) else { return false };
    let oauth = value.get("claudeAiOauth");
    let filled = |key: &str| oauth.and_then(|o| o.get(key)).and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty());
    filled("accessToken") || filled("refreshToken")
}

/// The candidate that carries a Claude login, else the first one found. One
/// service can hold several items (MCP OAuth tokens share the name).
pub fn pick_claude_credential_blob(candidates: &[Option<String>]) -> Option<String> {
    let present: Vec<&String> = candidates.iter().flatten().filter(|blob| !blob.is_empty()).collect();
    present.iter().find(|blob| has_claude_login(blob)).or(present.first()).map(|blob| (*blob).clone())
}

async fn read_keychain(service: &str) -> Option<String> {
    if !cfg!(target_os = "macos") || std::env::var("AUTOPILOT_USAGE_KEYCHAIN").as_deref() == Ok("0") {
        return None;
    }
    let account = std::env::var("USER").ok().filter(|user| !user.is_empty());
    let by_account = match account.as_deref() {
        Some(account) => find_generic_password(service, Some(account)).await,
        None => None,
    };
    if by_account.as_deref().is_some_and(has_claude_login) {
        return by_account;
    }
    pick_claude_credential_blob(&[by_account, find_generic_password(service, None).await])
}

async fn credential_file(dir: &Path) -> Option<String> {
    let file = dir.join(".credentials.json");
    let meta = tokio::fs::metadata(&file).await.ok()?;
    if !meta.is_file() || meta.len() > MAX_CREDENTIAL_BYTES {
        return None;
    }
    tokio::fs::read_to_string(&file).await.ok()
}

/// The raw credential JSON for a config directory. On macOS the keychain is
/// the live store; a leftover file can be older than the refreshed token.
pub async fn credential_blob(dir: &Path) -> Option<String> {
    if cfg!(target_os = "macos") {
        if let Some(blob) = read_keychain(&claude_keychain_service(dir)).await {
            return Some(blob);
        }
    }
    credential_file(dir).await
}

/// Where Claude Code keeps `.claude.json` for a config directory: beside the
/// default directory, inside a custom one.
pub fn app_state_file(dir: &Path) -> PathBuf {
    if is_default(dir) {
        PathBuf::from(format!("{}.json", dir.display()))
    } else {
        dir.join(".claude.json")
    }
}

#[derive(Debug, Clone)]
pub struct ClaudeOAuth {
    pub access_token: String,
    /// A refresh token is stored, so Claude Code can renew an expired token itself.
    pub refreshable: bool,
    pub subscription_type: Option<String>,
    pub rate_limit_tier: Option<String>,
    pub expires_at: Option<f64>,
}

/// The OAuth sign-in stored for exactly this config directory. Never falls
/// back to the default account: a variant must not inherit it.
pub async fn read_oauth(dir: &Path) -> Option<ClaudeOAuth> {
    let raw: Value = serde_json::from_str(&credential_blob(dir).await?).ok()?;
    let oauth = raw.get("claudeAiOauth");
    let field = |key: &str| oauth.and_then(|o| o.get(key));
    Some(ClaudeOAuth {
        access_token: text(field("accessToken"))?,
        refreshable: text(field("refreshToken")).is_some(),
        subscription_type: text(field("subscriptionType")),
        rate_limit_tier: text(field("rateLimitTier")),
        expires_at: num(field("expiresAt")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keychain_services_follow_claude_code() {
        assert_eq!(claude_keychain_service(&default_config_dir()), "Claude Code-credentials");
        // Fixture from Claude Code's own storage: sha256(configDir)[:8].
        assert_eq!(claude_keychain_service(Path::new("/Users/matthewdnye/.ccs/instances/iveg50")), "Claude Code-credentials-faf0d083");
        assert_eq!(
            claude_keychain_service(Path::new("/Users/matthewdnye/.ccs/instances/iveg50/")),
            claude_keychain_service(Path::new("/Users/matthewdnye/.ccs/instances/iveg50"))
        );
    }

    #[test]
    fn app_state_sits_beside_the_default_dir_only() {
        let default = default_config_dir();
        assert_eq!(app_state_file(&default), PathBuf::from(format!("{}.json", default.display())));
        assert_eq!(app_state_file(Path::new("/Users/me/.claude-work")), PathBuf::from("/Users/me/.claude-work/.claude.json"));
    }

    #[test]
    fn an_mcp_only_item_does_not_shadow_the_login() {
        let mcp_only = r#"{"mcpOAuth":{"amplitude|x":{}}}"#.to_owned();
        let login = r#"{"claudeAiOauth":{"accessToken":"a","refreshToken":"r"}}"#.to_owned();
        assert_eq!(pick_claude_credential_blob(&[Some(mcp_only.clone()), Some(login.clone())]), Some(login));
        assert_eq!(pick_claude_credential_blob(&[None, Some(mcp_only.clone())]), Some(mcp_only.clone()));
        assert_eq!(pick_claude_credential_blob(&[None, None]), None);
        let blanked = r#"{"claudeAiOauth":{"accessToken":"","refreshToken":""}}"#.to_owned();
        assert_eq!(pick_claude_credential_blob(&[Some(blanked.clone()), Some(mcp_only)]), Some(blanked));
    }

    #[test]
    fn a_single_file_profile_resolves_to_its_directory() {
        let default = default_config_dir();
        assert_eq!(config_dir(Path::new(&format!("{}.json", default.display()))), default);
        assert_eq!(config_dir(Path::new("/Users/me/.claude-work/.claude.json")), PathBuf::from("/Users/me/.claude-work"));
        assert_eq!(config_dir(Path::new("/Users/me/.claude-work")), PathBuf::from("/Users/me/.claude-work"));
    }

    #[test]
    fn a_run_keeps_its_snapshot_and_credential_store_apart() {
        let env = claude_run_config_env(Path::new("/run/home"), Path::new("/Users/me/.claude-work"));
        assert_eq!(env["CLAUDE_CONFIG_DIR"], "/run/home");
        assert_eq!(env["CLAUDE_SECURESTORAGE_CONFIG_DIR"], "/Users/me/.claude-work");
        let pinned = claude_run_config_env(Path::new("/run/home"), &default_config_dir());
        assert_eq!(pinned["CLAUDE_SECURESTORAGE_CONFIG_DIR"], "");
    }
}
