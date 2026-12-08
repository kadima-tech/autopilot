//! The install's GitHub account and a connection's config (`github-account.ts`,
//! `github-oauth-settings.ts`, and the credential half of `github.ts`).
//!
//! Authorizing GitHub identifies a person, not a repository: once the device
//! flow has run in one project, another project can list and link
//! repositories without approving a new code. The OAuth credential is
//! therefore stored once per GitHub host in `app_settings`, while a project's
//! `github` integration row keeps only what is project-specific. A project
//! may still carry its own `token`; that token wins over the account.
//!
//! Keeping a single copy also matters for expiring GitHub App tokens: refresh
//! tokens rotate on use, so two copies of one credential would invalidate each
//! other on the first renewal.

use std::sync::LazyLock;

use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use super::api::{reauthorization_message, redact_secrets, Credential, GithubError, Http, Request, GITHUB_API_URL};
use crate::db::stored_object;

/// The provider its connections are stored under.
pub const PROVIDER: &str = "github";
const ACCOUNT_KEY_PREFIX: &str = "integration:github:account:";
const DEFAULT_OAUTH_BASE_URL: &str = "https://github.com";
// `workflow` lets runs push changes under `.github/workflows/`; `read:packages`
// lets runs install the project's private packages from GitHub Packages.
const DEFAULT_OAUTH_SCOPE: &str = "repo workflow read:packages";
pub const DEFAULT_MAX_ISSUES: f64 = 1_000.0;
pub const MAX_ISSUES: f64 = 5_000.0;
/// Refresh a little before the token actually expires.
pub const TOKEN_REFRESH_SKEW_MS: f64 = 60_000.0;
pub const EXPIRED: &str = "The GitHub authorization has expired. Reconnect GitHub to authorize this project again.";

/// Config fields that make up the credential rather than the repository settings.
pub const CREDENTIAL_FIELDS: &[&str] = &["token", "tokenSource", "oauthLogin", "oauthScopes", "oauthConnectedAt", "oauthExpiresAt", "oauthRefreshToken", "oauthRefreshTokenExpiresAt"];

/// Set on a config only in memory, when the token came from the shared account. Never persisted.
pub const SHARED_CREDENTIAL_MARKER: &str = "sharedCredential";

/// The environment GitHub's settings are read from: the process's, or a test's.
#[derive(Debug, Clone, Default)]
pub struct Env(Vec<(String, String)>);

impl Env {
    const NAMES: [&'static str; 6] = ["GITHUB_TOKEN", "GITHUB_OAUTH_CLIENT_ID", "GITHUB_CLIENT_ID", "GITHUB_OAUTH_SCOPE", "GITHUB_OAUTH_BASE_URL", "GH_TOKEN"];

    pub fn process() -> Env {
        Env(Self::NAMES.iter().filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?))).collect())
    }

    pub fn of(pairs: &[(&str, &str)]) -> Env {
        Env(pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect())
    }

    /// The variable, trimmed; empty when unset.
    pub fn get(&self, name: &str) -> &str {
        self.0.iter().find(|(key, _)| key == name).map_or("", |(_, value)| js::trim(value))
    }

    fn oauth_client_id(&self) -> &str {
        Some(self.get("GITHUB_OAUTH_CLIENT_ID")).filter(|id| !id.is_empty()).unwrap_or_else(|| self.get("GITHUB_CLIENT_ID"))
    }
}

/// `text`: a string, trimmed; anything else is empty.
pub fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(|text| js::trim(text).to_string()).unwrap_or_default()
}

fn optional(value: Option<&Value>) -> Option<String> {
    Some(text(value)).filter(|text| !text.is_empty())
}

/// A config as an object; JSON text is parsed.
pub fn config_object(value: &Value) -> Map<String, Value> {
    stored_object(Some(value.clone()))
}

/// `githubApiBaseUrl`: the API host a config talks to, normalized for comparison.
pub fn api_base_of(raw: &Map<String, Value>) -> String {
    host_of(&text(raw.get("apiBaseUrl")))
}

/// `hostOf`: an API base as `githubApiBaseUrl` normalizes it.
fn host_of(api_base_url: &str) -> String {
    let base = js::trim(api_base_url);
    if base.is_empty() { GITHUB_API_URL } else { base }.trim_end_matches('/').to_string()
}

/// `hasOwnGithubToken`: the project row carries a token of its own.
pub fn has_own_token(raw: &Map<String, Value>) -> bool {
    !text(raw.get("token")).is_empty()
}

fn pick_credential(raw: &Map<String, Value>) -> Map<String, Value> {
    CREDENTIAL_FIELDS.iter().filter_map(|field| Some((field.to_string(), raw.get(*field)?.clone()))).collect()
}

/// `withoutGithubCredential`: a project config with every credential field (and the marker) removed.
pub fn without_credential(raw: &Map<String, Value>) -> Map<String, Value> {
    raw.iter().filter(|(key, _)| !CREDENTIAL_FIELDS.contains(&key.as_str()) && key.as_str() != SHARED_CREDENTIAL_MARKER).map(|(key, value)| (key.clone(), value.clone())).collect()
}

/// `withGithubAccount`: the project's own token when it has one, else the shared account's credential, marked as shared.
pub fn with_account(raw: &Map<String, Value>, account: Option<&Map<String, Value>>) -> Map<String, Value> {
    let Some(account) = account.filter(|_| !has_own_token(raw)) else { return raw.clone() };
    let mut merged = raw.clone();
    merged.extend(account.clone());
    merged.insert(SHARED_CREDENTIAL_MARKER.into(), Value::Bool(true));
    merged
}

fn account_key(api_base_url: &str) -> String {
    format!("{ACCOUNT_KEY_PREFIX}{}", host_of(api_base_url))
}

/// `publishIntegrationViews` for this tracker's connections that `only` names.
pub async fn publish(db: &PgPool, only: Value) -> Result<(), GithubError> {
    crate::domain::project_integrations::publish_native_views(db, &only, &[PROVIDER.to_string()]).await.map_err(|err| failed(format!("{err:#}")))
}

fn failed(err: impl std::fmt::Display) -> GithubError {
    GithubError::new(err.to_string())
}

async fn write_account(db: &PgPool, api_base_url: &str, credential: &Map<String, Value>) -> Result<(), GithubError> {
    sqlx::query("insert into app_settings (key, value, updated_at) values ($1, $2::jsonb, now()) on conflict (key) do update set value = excluded.value, updated_at = now()")
        .bind(account_key(api_base_url))
        .bind(Value::Object(pick_credential(credential)))
        .execute(db)
        .await
        .map_err(failed)?;
    Ok(())
}

/// Move the newest working OAuth credential saved on a project row (before
/// credentials were shared) to the account, so an existing connection carries
/// over to every project without authorizing again.
async fn adopt_project_credential(db: &PgPool, api_base_url: &str) -> Result<Option<Map<String, Value>>, GithubError> {
    let rows = sqlx::query("select id, config, status from project_integrations where provider = 'github'").fetch_all(db).await.map_err(failed)?;
    let mut candidates: Vec<(String, Map<String, Value>)> = Vec::new();
    for row in rows {
        let config = stored_object(row.try_get("config").map_err(failed)?);
        let status = stored_object(row.try_get("status").map_err(failed)?);
        if has_own_token(&config) && !text(config.get("oauthConnectedAt")).is_empty() && status.get("auth").and_then(Value::as_str) != Some("needs_reauth") && api_base_of(&config) == api_base_url {
            candidates.push((row.try_get("id").map_err(failed)?, config));
        }
    }
    // Newest connection first; the sort is stable, so ties keep the table's order.
    candidates.sort_by_key(|(_, config)| std::cmp::Reverse(text(config.get("oauthConnectedAt"))));
    let Some((id, config)) = candidates.into_iter().next() else { return Ok(None) };
    let credential = pick_credential(&config);
    write_account(db, api_base_url, &credential).await?;
    sqlx::query("update project_integrations set config = $2::jsonb, updated_at = now() where id = $1").bind(&id).bind(Value::Object(without_credential(&config))).execute(db).await.map_err(failed)?;
    publish(db, json!({ "provider": "github" })).await?;
    Ok(Some(credential))
}

/// `loadGithubAccount`: the shared credential for a GitHub host, or none when none is connected.
pub async fn load_account(db: &PgPool, api_base_url: &str) -> Result<Option<Map<String, Value>>, GithubError> {
    let host = host_of(api_base_url);
    let value: Option<Value> = sqlx::query_scalar("select value from app_settings where key = $1").bind(account_key(&host)).fetch_optional(db).await.map_err(failed)?;
    match value {
        Some(value) => {
            let credential = pick_credential(&stored_object(Some(value)));
            Ok(has_own_token(&credential).then_some(credential))
        }
        None => adopt_project_credential(db, &host).await,
    }
}

/// `saveGithubAccount`: store a freshly authorized credential as the account
/// for its host. Projects that authenticate through the account and were
/// waiting for a reconnect are healthy again.
pub async fn save_account(db: &PgPool, api_base_url: &str, credential: &Map<String, Value>) -> Result<(), GithubError> {
    let host = host_of(api_base_url);
    write_account(db, &host, credential).await?;
    let rows = sqlx::query("select id, config from project_integrations where provider = 'github' and status->>'auth' = 'needs_reauth'").fetch_all(db).await.map_err(failed)?;
    for row in rows {
        let config = stored_object(row.try_get("config").map_err(failed)?);
        if has_own_token(&config) || api_base_of(&config) != host {
            continue;
        }
        sqlx::query(
            "update project_integrations
                set status = coalesce(status, '{}'::jsonb) || '{\"state\":\"idle\",\"message\":null,\"auth\":\"connected\",\"authMessage\":null}'::jsonb,
                    updated_at = now()
              where id = $1",
        )
        .bind(row.try_get::<String, _>("id").map_err(failed)?)
        .execute(db)
        .await
        .map_err(failed)?;
    }
    publish(db, json!({ "provider": "github" })).await
}

/// `patchGithubAccount`: merge a renewed token into the stored account credential.
pub async fn patch_account(db: &PgPool, api_base_url: &str, patch: &Map<String, Value>) -> Result<(), GithubError> {
    let host = host_of(api_base_url);
    let mut current = load_account(db, &host).await?.unwrap_or_default();
    current.extend(patch.clone());
    write_account(db, &host, &current).await?;
    publish(db, json!({ "provider": "github" })).await
}

/* ------------------------------------------------------------------ */
/* OAuth settings                                                      */
/* ------------------------------------------------------------------ */

/// GitHub OAuth App settings (`GithubOAuthSettings`).
#[derive(Debug, Clone, PartialEq)]
pub struct OAuthSettings {
    pub client_id: String,
    pub scope: String,
    /// The web host that serves the OAuth endpoints (not api.github.com).
    pub base_url: String,
}

/// `githubOAuthBaseUrl`: the OAuth endpoints live on the web host, while the
/// REST client talks to `api.github.com` (or `<host>/api/v3` on GitHub Enterprise).
pub fn oauth_base_url(api_base_url: Option<&str>) -> String {
    static API_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://api\.github\.com$").unwrap());
    static API_V3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)/api/v3$").unwrap());
    let raw = api_base_url.map(js::trim).filter(|raw| !raw.is_empty()).unwrap_or(DEFAULT_OAUTH_BASE_URL);
    let without_slash = raw.trim_end_matches('/');
    if API_HOST.is_match(without_slash) {
        return DEFAULT_OAUTH_BASE_URL.to_string();
    }
    API_V3.replace(without_slash, "").into_owned()
}

fn scope_list(value: &str) -> Vec<String> {
    value.split(|c: char| c.is_whitespace() || c == ',').map(str::trim).filter(|scope| !scope.is_empty()).map(str::to_string).collect()
}

/// `requestedGithubOAuthScopes`: the scopes the OAuth flow asks for (`GITHUB_OAUTH_SCOPE` or the default).
pub fn requested_scopes(env: &Env) -> Vec<String> {
    let configured = env.get("GITHUB_OAUTH_SCOPE");
    scope_list(if configured.is_empty() { DEFAULT_OAUTH_SCOPE } else { configured })
}

/// Whether a granted scope covers a requested one. GitHub scopes nest: `repo`
/// covers `repo:status` and `public_repo`, `write:packages` covers `read:packages`.
fn scope_covers(granted: &str, requested: &str) -> bool {
    if granted == requested {
        return true;
    }
    if granted == "repo" {
        return requested == "public_repo" || requested.starts_with("repo:");
    }
    let split = |scope: &str| {
        let mut parts = scope.split(':');
        (parts.next().unwrap_or_default().to_string(), parts.next().map(str::to_string))
    };
    let ((granted_level, granted_resource), (requested_level, requested_resource)) = (split(granted), split(requested));
    let Some(granted_resource) = granted_resource.filter(|resource| !resource.is_empty()) else { return false };
    if Some(&granted_resource) != requested_resource.as_ref() {
        return false;
    }
    let rank = |level: &str| match level {
        "read" => 1,
        "write" => 2,
        "admin" => 3,
        _ => 0,
    };
    rank(&granted_level) > rank(&requested_level) && rank(&requested_level) > 0
}

/// `missingGithubOAuthScopes`: requested scopes a connection was not granted;
/// empty when nothing was recorded (a pasted token).
pub fn missing_scopes(granted: &[String], env: &Env) -> Vec<String> {
    if granted.is_empty() {
        return Vec::new();
    }
    requested_scopes(env).into_iter().filter(|requested| !granted.iter().any(|scope| scope_covers(scope, requested))).collect()
}

/// `parseGithubOAuthSettings`.
pub fn parse_oauth_settings(env: &Env, api_base_url: Option<&str>) -> Result<OAuthSettings, String> {
    let client_id = env.oauth_client_id();
    if client_id.is_empty() {
        return Err("GitHub OAuth is not configured: set GITHUB_OAUTH_CLIENT_ID to the client id of a GitHub OAuth App with device flow enabled.".into());
    }
    let base = api_base_url.filter(|base| !base.is_empty()).unwrap_or_else(|| env.get("GITHUB_OAUTH_BASE_URL"));
    Ok(OAuthSettings { client_id: client_id.to_string(), scope: requested_scopes(env).join(" "), base_url: oauth_base_url(Some(base)) })
}

/* ------------------------------------------------------------------ */
/* A connection's config                                               */
/* ------------------------------------------------------------------ */

/// `GithubConfig`: a GitHub Issues connection, per project.
#[derive(Debug, Clone, PartialEq)]
pub struct GithubConfig {
    pub token: String,
    pub owner: String,
    pub repo: String,
    pub api_base_url: String,
    pub assignee_login: Option<String>,
    pub import_issues: bool,
    pub export_tasks: bool,
    pub auto_start: bool,
    pub exclude_labels: Vec<String>,
    pub max_issues: f64,
    pub conflict_policy: &'static str,
    pub oauth_available: bool,
    pub oauth_login: Option<String>,
    pub oauth_scopes: Vec<String>,
    pub oauth_missing_scopes: Vec<String>,
    pub oauth_connected_at: Option<String>,
    pub oauth_expires_at: Option<String>,
    pub refresh_token: Option<String>,
    pub oauth_refresh_token_expires_at: Option<String>,
    pub shared_credential: bool,
}

impl GithubConfig {
    pub fn credential(&self) -> Credential {
        Credential { token: self.token.clone(), api_base_url: self.api_base_url.clone() }
    }
}

fn label_list(value: Option<&Value>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str().map(js::trim).filter(|label| !label.is_empty()))
        .filter(|label| seen.insert(label.to_lowercase()))
        .map(str::to_string)
        .collect()
}

/// `parseGithubRepository`: `acme/web`, or `owner` + `repo` separately.
pub fn parse_repository(raw: &Map<String, Value>) -> (String, String) {
    let repository = text(raw.get("repository"));
    let split: Vec<&str> = if repository.contains('/') { repository.split('/').collect() } else { Vec::new() };
    let part = |index: usize| split.get(index).map(|part| js::trim(part).to_string()).unwrap_or_default();
    let owner = optional(raw.get("owner")).unwrap_or_else(|| part(0));
    let repo = optional(raw.get("repo")).unwrap_or_else(|| part(1));
    (owner, repo)
}

/// `parseGithubConfig`.
pub fn parse_config(value: &Value, env: &Env) -> Result<GithubConfig, String> {
    let raw = config_object(value);
    let (owner, repo) = parse_repository(&raw);
    if !text(raw.get("repository")).is_empty() && (owner.is_empty() || repo.is_empty()) {
        return Err("GitHub repository must be written as \"owner/name\"".into());
    }
    let requested_max = js::to_number(raw.get("maxIssues"));
    let max_issues = if requested_max.is_finite() && requested_max > 0.0 { MAX_ISSUES.min(requested_max.floor().max(1.0)) } else { DEFAULT_MAX_ISSUES };
    let oauth_scopes: Vec<String> = raw.get("oauthScopes").and_then(Value::as_array).into_iter().flatten().filter_map(|scope| scope.as_str().map(str::to_string)).collect();
    let flag = |key: &str| raw.get(key).and_then(Value::as_bool).unwrap_or(true);
    Ok(GithubConfig {
        token: optional(raw.get("token")).unwrap_or_else(|| env.get("GITHUB_TOKEN").to_string()),
        owner,
        repo,
        api_base_url: api_base_of(&raw),
        assignee_login: optional(raw.get("assigneeLogin")),
        import_issues: flag("importIssues"),
        export_tasks: flag("exportTasks"),
        auto_start: flag("autoStart"),
        exclude_labels: label_list(raw.get("excludeLabels")),
        max_issues,
        conflict_policy: if raw.get("conflictPolicy").and_then(Value::as_str) == Some("remote") { "remote" } else { "local" },
        oauth_available: !env.oauth_client_id().is_empty(),
        oauth_login: optional(raw.get("oauthLogin")),
        oauth_missing_scopes: missing_scopes(&oauth_scopes, env),
        oauth_scopes,
        oauth_connected_at: optional(raw.get("oauthConnectedAt")),
        oauth_expires_at: optional(raw.get("oauthExpiresAt")),
        refresh_token: optional(raw.get("oauthRefreshToken")),
        oauth_refresh_token_expires_at: optional(raw.get("oauthRefreshTokenExpiresAt")),
        shared_credential: raw.get(SHARED_CREDENTIAL_MARKER) == Some(&Value::Bool(true)),
    })
}

/// `githubTokenExpiresSoon`: the stored OAuth access token is at or near its recorded expiry.
pub fn token_expires_soon(config: &GithubConfig, now_ms: f64) -> bool {
    config.oauth_expires_at.as_deref().and_then(js::parse_date_ms).is_some_and(|expires_at| expires_at <= now_ms + TOKEN_REFRESH_SKEW_MS)
}

/// `githubRefreshTokenUsable`: the stored refresh token (if any) can still be exchanged.
pub fn refresh_token_usable(config: &GithubConfig, now_ms: f64) -> bool {
    if config.refresh_token.is_none() {
        return false;
    }
    match config.oauth_refresh_token_expires_at.as_deref() {
        None => true,
        Some(at) => js::parse_date_ms(at).is_none_or(|expires_at| expires_at > now_ms),
    }
}

/* ------------------------------------------------------------------ */
/* Renewal                                                             */
/* ------------------------------------------------------------------ */

/// `markGithubNeedsReauthorization`: persist the "only the user can fix this"
/// state on the row, so a restart still shows it instead of retrying a dead token.
pub async fn mark_needs_reauthorization(db: &PgPool, integration_id: &str, message: &str) -> Result<(), GithubError> {
    let safe = redact_secrets(message);
    let payload = json!({ "state": "error", "message": safe, "auth": "needs_reauth", "authMessage": safe });
    crate::domain::tracker_sync::set_status(db, PROVIDER, integration_id, payload, false).await.map_err(|err| failed(format!("{err:#}")))
}

/// A renewed user access token (`RefreshedGithubToken`).
#[derive(Debug, Clone, PartialEq)]
pub struct Refreshed {
    pub access_token: String,
    pub refresh_token: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<String>,
    pub refresh_token_expires_at: Option<String>,
}

fn positive_seconds(value: Option<&Value>) -> Option<f64> {
    let seconds = js::to_number(value);
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

/// `scopesFrom`: GitHub's space-separated scope list.
pub fn scopes_from(value: Option<&Value>) -> Vec<String> {
    text(value).split_whitespace().map(str::to_string).collect()
}

/// `refreshGithubOAuthAccessToken`: exchange a refresh token for a new user
/// access token. A rejected refresh token is an authorization error.
pub async fn refresh_access_token(config: &GithubConfig, http: &dyn Http, env: &Env, now_ms: f64) -> Result<Refreshed, GithubError> {
    let Some(refresh_token) = config.refresh_token.as_deref() else {
        return Err(GithubError::auth("The GitHub authorization expired and cannot be renewed. Reconnect GitHub to authorize this project again."));
    };
    let settings = parse_oauth_settings(env, Some(&config.api_base_url)).map_err(GithubError::new)?;
    let request = Request::new("POST", format!("{}/login/oauth/access_token", settings.base_url))
        .header("accept", "application/json")
        .form(&[("client_id", &settings.client_id), ("grant_type", "refresh_token"), ("refresh_token", refresh_token)]);
    let reply = http.send(request).await.map_err(|err| GithubError::new(format!("Could not reach GitHub to renew the authorization: {}", redact_secrets(&err))))?;
    let payload = reply.payload();
    let error = text(payload.get("error"));
    if !reply.ok() || !error.is_empty() || text(payload.get("access_token")).is_empty() {
        let detail = optional(payload.get("error_description")).or_else(|| Some(error.clone()).filter(|error| !error.is_empty())).unwrap_or_else(|| format!("HTTP {}", reply.status));
        if ["bad_refresh_token", "invalid_grant", "expired_token", "access_denied"].contains(&error.as_str()) || reply.status == 401 {
            return Err(GithubError::auth(reauthorization_message(Some(&detail))));
        }
        return Err(GithubError::new(format!("GitHub could not renew the authorization: {}", redact_secrets(&detail))));
    }
    let scopes = scopes_from(payload.get("scope"));
    Ok(Refreshed {
        access_token: text(payload.get("access_token")),
        refresh_token: optional(payload.get("refresh_token")).unwrap_or_else(|| refresh_token.to_string()),
        scopes: if scopes.is_empty() { config.oauth_scopes.clone() } else { scopes },
        expires_at: positive_seconds(payload.get("expires_in")).map(|seconds| js::iso_from_ms(now_ms + seconds * 1000.0)),
        refresh_token_expires_at: positive_seconds(payload.get("refresh_token_expires_in")).map(|seconds| js::iso_from_ms(now_ms + seconds * 1000.0)).or_else(|| config.oauth_refresh_token_expires_at.clone()),
    })
}

/// A connection row as `resolveGithubCredential` reads it: its id and stored config.
#[derive(Debug, Clone)]
pub struct Connection {
    pub id: String,
    pub config: Value,
}

/// A project's config with the install's shared account filled in when the
/// project has no token of its own (`withSharedCredential`), and that account.
pub async fn with_shared_credential(db: &PgPool, raw: &Map<String, Value>) -> Result<(Map<String, Value>, Option<Map<String, Value>>), GithubError> {
    let account = if has_own_token(raw) { None } else { load_account(db, &api_base_of(raw)).await? };
    Ok((with_account(raw, account.as_ref()), account))
}

/// `resolveGithubCredential`: a config whose access token can be used right
/// now. An expired token is renewed and persisted first when a refresh token
/// can renew it; otherwise the connection becomes explicitly `needs_reauth`.
/// A project without a connection (`None`) authenticates as the shared account.
pub async fn resolve_credential(db: &PgPool, integration: Option<&Connection>, http: &dyn Http, env: &Env, now_ms: f64) -> Result<GithubConfig, GithubError> {
    let raw = integration.map(|row| config_object(&row.config)).unwrap_or_default();
    let api_base_url = api_base_of(&raw);
    let (effective, account) = with_shared_credential(db, &raw).await?;
    let config = parse_config(&Value::Object(effective.clone()), env).map_err(GithubError::new)?;
    if config.token.is_empty() || !token_expires_soon(&config, now_ms) {
        return Ok(config);
    }
    let mark = |message: String| async move {
        if let Some(row) = integration {
            mark_needs_reauthorization(db, &row.id, &message).await?;
        }
        Err::<GithubConfig, GithubError>(GithubError::auth(message))
    };
    if !refresh_token_usable(&config, now_ms) {
        return mark(EXPIRED.to_string()).await;
    }
    let refreshed = match refresh_access_token(&config, http, env, now_ms).await {
        Ok(refreshed) => refreshed,
        // The stored token is already unusable, so a renewal failure must not leave the connection looking healthy.
        Err(err) if err.auth => return mark(err.message).await,
        Err(err) => return mark(format!("GitHub could not renew the authorization: {} Reconnect GitHub to authorize this project again.", redact_secrets(&err.message))).await,
    };
    let patch: Map<String, Value> = json!({
        "token": refreshed.access_token,
        "oauthRefreshToken": refreshed.refresh_token,
        "oauthScopes": refreshed.scopes,
        "oauthExpiresAt": refreshed.expires_at,
        "oauthRefreshTokenExpiresAt": refreshed.refresh_token_expires_at,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    // Persist the renewal where the credential lives: refresh tokens rotate, so a stale copy would be rejected next time.
    if account.is_some() {
        patch_account(db, &api_base_url, &patch).await?;
    }
    if let Some(row) = integration {
        sqlx::query(
            "update project_integrations
                set config = case when $3::boolean then config else config || $2::jsonb end,
                    status = coalesce(status, '{}'::jsonb) || '{\"auth\":\"connected\",\"authMessage\":null}'::jsonb,
                    updated_at = now()
              where id = $1",
        )
        .bind(&row.id)
        .bind(Value::Object(patch.clone()))
        .bind(account.is_some())
        .execute(db)
        .await
        .map_err(failed)?;
        publish(db, json!({ "id": row.id })).await?;
    }
    let mut renewed = effective;
    renewed.extend(patch);
    parse_config(&Value::Object(renewed), env).map_err(GithubError::new)
}
