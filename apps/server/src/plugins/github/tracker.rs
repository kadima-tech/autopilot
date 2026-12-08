//! GitHub Issues as a project's tracker (`githubIntegrationDriver`).
//!
//! A GitHub repository has no workflow states or team: an issue is open or
//! closed. The board's richer columns are mapped at those two boundaries and
//! everything in between stays local. The connection owns the repository, the
//! token and the claim identity, so one project can point at `acme/web` and
//! another at `acme/api`. The sync and the claim are `sync.rs`.

use autopilot_contracts::js;
use autopilot_contracts::views::{ProjectIntegrationAuth, ProjectIntegrationAuthState};
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use super::account::{config_object, parse_config, refresh_token_usable, resolve_credential, token_expires_soon, with_shared_credential, Connection, Env, GithubConfig, EXPIRED, PROVIDER, TOKEN_REFRESH_SKEW_MS};
use super::api::{reauthorization_message, LiveHttp, API_VERSION, AUTH_FAILURE};
use super::bug_report_store::{image_request as store_image_request, BugReportStore};
use super::sync::{claim, sync_all, sync_project};
use super::web_base;
use crate::domain::hosted_commands::Reach;
use crate::domain::slug::slugify;
use crate::domain::ticket_images::{download_ticket_images, ticket_image_references, ImageRequest};
use crate::domain::tracker_sync::first_connection;
use crate::plugin_host::process::CallError;
use crate::plugins::native::{no_such_method, NativeTracker, TrackerAnswer};

impl GithubConfig {
    /// `publicConfig`: what a client may see; the credential only as `hasToken`.
    pub fn public(&self) -> Value {
        json!({
            "hasToken": !self.token.is_empty(),
            "hasRefreshToken": self.refresh_token.is_some(),
            "tokenSource": if self.oauth_connected_at.is_some() { Some("oauth") } else if !self.token.is_empty() { Some("token") } else { None },
            "oauthLogin": self.oauth_login,
            "oauthScopes": self.oauth_scopes,
            "oauthMissingScopes": self.oauth_missing_scopes,
            "oauthConnectedAt": self.oauth_connected_at,
            "oauthExpiresAt": self.oauth_expires_at,
            "oauthAvailable": self.oauth_available,
            "sharedCredential": self.shared_credential,
            "owner": self.owner,
            "repo": self.repo,
            "repository": if self.owner.is_empty() || self.repo.is_empty() { String::new() } else { format!("{}/{}", self.owner, self.repo) },
            "assigneeLogin": self.assignee_login,
            "importIssues": self.import_issues,
            "exportTasks": self.export_tasks,
            "autoStart": self.auto_start,
            "excludeLabels": self.exclude_labels,
            "maxIssues": js::number_value(self.max_issues),
            "conflictPolicy": self.conflict_policy,
        })
    }

    /// The config as `parseConfig` answers it.
    pub fn json(&self) -> Value {
        json!({
            "token": self.token,
            "owner": self.owner,
            "repo": self.repo,
            "apiBaseUrl": self.api_base_url,
            "assigneeLogin": self.assignee_login,
            "importIssues": self.import_issues,
            "exportTasks": self.export_tasks,
            "autoStart": self.auto_start,
            "excludeLabels": self.exclude_labels,
            "maxIssues": js::number_value(self.max_issues),
            "conflictPolicy": self.conflict_policy,
            "oauthAvailable": self.oauth_available,
            "oauthLogin": self.oauth_login,
            "oauthScopes": self.oauth_scopes,
            "oauthMissingScopes": self.oauth_missing_scopes,
            "oauthConnectedAt": self.oauth_connected_at,
            "oauthExpiresAt": self.oauth_expires_at,
            "refreshToken": self.refresh_token,
            "oauthRefreshTokenExpiresAt": self.oauth_refresh_token_expires_at,
            "sharedCredential": self.shared_credential,
        })
    }

    pub fn configured(&self) -> bool {
        !self.token.is_empty() && !self.owner.is_empty() && !self.repo.is_empty()
    }
}

/// `githubCredentialExpiry`: why the stored token can no longer authenticate.
/// An expired token a refresh token can renew is not one: it is renewed before the next request.
fn credential_expiry(config: &GithubConfig, now_ms: f64) -> Option<&'static str> {
    (token_expires_soon(config, now_ms) && !refresh_token_usable(config, now_ms)).then_some(EXPIRED)
}

/// `githubAuthChangesAt`: when `credential_expiry` starts answering with nothing
/// written: the token's expiry, once no refresh token can renew it.
pub fn auth_changes_at(config: &GithubConfig) -> Option<f64> {
    if config.token.is_empty() {
        return None;
    }
    let expiring = js::parse_date_ms(config.oauth_expires_at.as_deref()?)? - TOKEN_REFRESH_SKEW_MS;
    if config.refresh_token.is_none() {
        return Some(expiring);
    }
    let refresh_expires_at = js::parse_date_ms(config.oauth_refresh_token_expires_at.as_deref()?)?;
    Some(expiring.max(refresh_expires_at))
}

/// `mapGithubAuth`: the connection's auth from its config and its stored status.
pub fn map_auth(config: &GithubConfig, status: &Map<String, Value>, now_ms: f64) -> ProjectIntegrationAuth {
    let reauth = |message: String| ProjectIntegrationAuth { state: ProjectIntegrationAuthState::NeedsReauth, message: Some(message), reconnectable: config.oauth_available };
    if config.token.is_empty() {
        return ProjectIntegrationAuth { state: ProjectIntegrationAuthState::Disconnected, message: None, reconnectable: config.oauth_available };
    }
    if let Some(expiry) = credential_expiry(config, now_ms) {
        return reauth(expiry.to_string());
    }
    let stored = |key: &str| status.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    if stored("auth") == Some("needs_reauth") {
        return reauth(stored("authMessage").map_or_else(|| reauthorization_message(Some("the saved credential was rejected")), str::to_string));
    }
    // Rows written before the explicit auth state existed still carry the
    // generic "Bad credentials" sync error: repairable rather than healthy.
    if let Some(message) = stored("message").filter(|message| stored("state") == Some("error") && AUTH_FAILURE.is_match(message)) {
        return reauth(reauthorization_message(Some(message)));
    }
    ProjectIntegrationAuth { state: ProjectIntegrationAuthState::Connected, message: None, reconnectable: false }
}

/// An issue a card mirrors (`GithubIssueRef`).
#[derive(Debug, Clone, PartialEq)]
pub struct IssueRef {
    pub owner: String,
    pub repo: String,
    pub number: i64,
}

/// `githubIssueForTask`: the issue a GitHub-backed card carries, from the fields the sync writes.
pub fn issue_for_task(task: &Value) -> Option<IssueRef> {
    let metadata = config_object(task.get("external_metadata").unwrap_or(&Value::Null));
    let repository = metadata.get("repository").filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({}));
    let identifier = js::to_string(task.get("external_identifier")).unwrap_or_default();
    let matched = regex::Regex::new(r"^([^/]+)/([^#]+)#(\d+)$").unwrap().captures(js::trim(&identifier)).map(|caps| (caps[1].to_string(), caps[2].to_string(), caps[3].to_string()));
    let pick = |values: [Option<&Value>; 2], fallback: Option<String>| values.into_iter().flatten().find(|value| !value.is_null()).and_then(|value| js::to_string(Some(value))).or(fallback).map(|text| js::trim(&text).to_string()).unwrap_or_default();
    let owner = pick([repository.get("owner"), metadata.get("owner")], matched.as_ref().map(|m| m.0.clone()));
    let repo = pick([repository.get("repo"), metadata.get("repo")], matched.as_ref().map(|m| m.1.clone()));
    let number = [task.get("external_number"), metadata.get("number")].into_iter().flatten().find(|value| !value.is_null()).map_or_else(|| matched.as_ref().map_or(0.0, |m| js::to_number(Some(&json!(m.2)))), |value| js::to_number(Some(value)));
    (!owner.is_empty() && !repo.is_empty() && number.is_finite() && number > 0.0).then_some(IssueRef { owner, repo, number: number as i64 })
}

/// `githubIssueBranch`: the issue number is part of the branch so a branch
/// pairs back to its issue even after a restart or a rename.
pub fn issue_branch(title: &str, workstream_id: &str, issue: &IssueRef) -> String {
    let tail: String = workstream_id.chars().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect();
    format!("agent/gh-{}-{}-{tail}", issue.number, slugify(title))
}

/// `ticket`: how a change request names a GitHub card's issue. A
/// same-repository issue stays `#42`; another repository's is fully qualified.
pub fn ticket(task: &Value, repository_slug: &Value) -> Value {
    if js::to_string(task.get("external_source")).as_deref() != Some(PROVIDER) {
        return Value::Null;
    }
    let Some(issue) = issue_for_task(task) else { return Value::Null };
    let repository = format!("{}/{}", issue.owner, issue.repo);
    let same = js::trim(&js::to_string(Some(repository_slug)).unwrap_or_default()).to_lowercase() == repository.to_lowercase();
    let reference = if same { format!("#{}", issue.number) } else { format!("{repository}#{}", issue.number) };
    let url = task.get("external_url").and_then(Value::as_str).map(js::trim).filter(|url| !url.is_empty());
    json!({
        "provider": PROVIDER,
        "reference": reference,
        "key": format!("#{}", issue.number),
        "url": url,
        "repository": repository,
        "closes": format!("Closes {reference}"),
        "partOf": format!("Part of {reference}"),
    })
}

/// `workLink`: the branch and the workstream's external id carry the issue,
/// so a pull request pairs back to it.
pub fn work_link(task: &Value, title: &str, workstream_id: &str) -> Value {
    match issue_for_task(task) {
        Some(issue) => json!({ "branch": issue_branch(title, workstream_id, &issue), "externalId": format!("{}/{}#{}", issue.owner, issue.repo, issue.number) }),
        None => Value::Null,
    }
}

/// `githubImageRequest`: how to download an image an issue links to, with
/// the connection's token. A repository file (`…/blob/<ref>/<path>?raw=true`
/// or `raw.githubusercontent.com`) goes
/// through the contents API, since the web URLs take no token and the
/// repository is often private; an issue upload is fetched with the token. The
/// token never goes to a host outside GitHub; other links are `None`.
pub fn image_request(raw: &str, token: &str, api_base_url: &str) -> Option<ImageRequest> {
    let url = url::Url::parse(raw).ok()?;
    let api = api_base_url.trim_end_matches('/');
    let web = url::Url::parse(&web_base(api)).ok()?;
    let auth: Vec<(String, String)> = if token.is_empty() { Vec::new() } else { vec![("authorization".into(), format!("Bearer {token}"))] };
    let segments: Vec<String> = url.path().split('/').filter(|segment| !segment.is_empty()).map(|segment| crate::auth::decode_uri_component(segment).unwrap_or_else(|| segment.to_string())).collect();
    let contents = |owner: &str, repo: &str, reference: &str, file: &[String]| {
        let path = file.iter().map(|part| crate::auth::encode_uri_component(part)).collect::<Vec<_>>().join("/");
        let mut headers = auth.clone();
        headers.push(("accept".into(), "application/vnd.github.raw".into()));
        headers.push(("x-github-api-version".into(), API_VERSION.into()));
        let encode = crate::auth::encode_uri_component;
        ImageRequest { url: format!("{api}/repos/{}/{}/contents/{path}?ref={}", encode(owner), encode(repo), encode(reference)), headers }
    };
    let host = |url: &url::Url| url.host_str().map(|host| url.port().map_or_else(|| host.to_string(), |port| format!("{host}:{port}")));
    if url.scheme() == web.scheme() && host(&url) == host(&web) {
        if let [owner, repo, kind, reference, file @ ..] = segments.as_slice() {
            if !file.is_empty() && (kind == "blob" || kind == "raw") {
                return Some(contents(owner, repo, reference, file));
            }
        }
        let kind = segments.get(2).map(String::as_str);
        if segments.first().map(String::as_str) == Some("user-attachments") || kind == Some("assets") || kind == Some("files") {
            return Some(ImageRequest { url: url.to_string(), headers: auth });
        }
        return None;
    }
    let on_github = web.host_str() == Some("github.com") && url.scheme() == "https";
    if on_github && url.host_str() == Some("raw.githubusercontent.com") {
        return match segments.as_slice() {
            [owner, repo, reference, file @ ..] if !file.is_empty() => Some(contents(owner, repo, reference, file)),
            _ => None,
        };
    }
    // GitHub's image hosts: signed URLs carry their own authorization.
    if on_github && url.host_str().is_some_and(|host| host.ends_with(".githubusercontent.com")) {
        return Some(ImageRequest { url: url.to_string(), headers: Vec::new() });
    }
    None
}

/// `githubTicketImages`: the images an issue's body embeds, GitHub-hosted ones
/// with the project's credential and a bug report's screenshot with the
/// private store's read key. Without a GitHub credential only the store's
/// images are downloaded.
async fn ticket_images(db: &PgPool, task: &Value, markdown: &str) -> Result<Value, CallError> {
    if ticket_image_references(markdown).is_empty() {
        return Ok(json!([]));
    }
    let project_id = js::to_string(task.get("project_id")).unwrap_or_default();
    let integration = first_connection(db, PROVIDER, &project_id).await.map_err(|err| CallError::new(format!("{err:#}")))?;
    let connection = integration.map(|row| Connection { id: js::to_string(row.get("id")).unwrap_or_default(), config: row.get("config").cloned().unwrap_or(Value::Null) });
    let config = resolve_credential(db, connection.as_ref(), &LiveHttp, &Env::process(), js::now_ms()).await.ok();
    let store = BugReportStore::from_process();
    Ok(Value::Array(download_ticket_images(markdown, |url| config.as_ref().and_then(|config| image_request(url, &config.token, &config.api_base_url)).or_else(|| store_image_request(url, &store))).await))
}

pub struct GitHubTracker;

impl NativeTracker for GitHubTracker {
    fn provider(&self) -> &'static str {
        PROVIDER
    }

    fn label(&self) -> &'static str {
        "GitHub Issues"
    }

    fn ticket_noun(&self) -> &'static str {
        "The GitHub issue"
    }

    fn view(&self, raw: &Value) -> Result<(Value, bool), String> {
        let config = parse_config(raw, &Env::process())?;
        Ok((config.public(), config.configured()))
    }

    fn auth(&self, raw: &Value, status: &Map<String, Value>, now_ms: f64) -> Option<ProjectIntegrationAuth> {
        parse_config(raw, &Env::process()).ok().map(|config| map_auth(&config, status, now_ms))
    }

    fn auth_changes_at(&self, raw: &Value) -> Option<f64> {
        auth_changes_at(&parse_config(raw, &Env::process()).ok()?)
    }

    fn with_shared_credential<'a>(&'a self, db: &'a PgPool, raw: Map<String, Value>) -> BoxFuture<'a, Map<String, Value>> {
        Box::pin(async move { with_shared_credential(db, &raw).await.map_or(raw, |(effective, _)| effective) })
    }

    fn call<'a>(&'a self, reach: &'a Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<TrackerAnswer, CallError>> {
        Box::pin(async move {
            let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);
            let text = |index: usize| js::to_string(args.get(index)).unwrap_or_default();
            let failed = |err: anyhow::Error| CallError::new(format!("{err:#}"));
            let env = Env::process();
            let parsed = || parse_config(&arg(0), &env).map_err(CallError::new);
            let quiet = |value: Value| Ok(TrackerAnswer::quiet(value));
            match method {
                "parseConfig" => quiet(parsed()?.json()),
                "autoStart" => quiet(Value::Bool(arg(0).get("autoStart") != Some(&Value::Bool(false)))),
                "configured" => quiet(Value::Bool(parsed()?.configured())),
                "publicConfig" => quiet(parsed()?.public()),
                "ticket" => quiet(ticket(&arg(0), &arg(1))),
                "workLink" => quiet(work_link(&arg(0), &text(1), &text(2))),
                "ticketImages" => quiet(ticket_images(reach.db, &arg(0), &text(1)).await?),
                "syncProject" => {
                    let integration = arg(1).get("integrationId").and_then(Value::as_str).map(str::to_string);
                    let result = sync_project(reach.db, &LiveHttp, &env, &text(0), integration.as_deref()).await.map_err(failed)?;
                    Ok(TrackerAnswer { result, notified: true })
                }
                "syncAll" => {
                    let result = sync_all(reach.db, &LiveHttp, &env).await.map_err(failed)?;
                    let notified = result["integrations"].as_f64().unwrap_or_default() > 0.0;
                    Ok(TrackerAnswer { result, notified })
                }
                "claim" => {
                    let result = claim(reach.db, &LiveHttp, &env, &text(0)).await.map_err(failed)?;
                    let notified = result["claimed"] == Value::Bool(true);
                    Ok(TrackerAnswer { result, notified })
                }
                _ => Err(no_such_method(method)),
            }
        })
    }
}
