//! GitHub's OAuth device flow for a project's connection (`github-oauth.ts`).
//!
//! A local install cannot keep an OAuth client secret and has no stable public
//! callback URL. The device authorization grant is the flow built for that:
//! the server needs only the public client id, the user approves a short code
//! in the browser, and the access token becomes the install's GitHub account
//! (`account.rs`). The browser never receives the device code or the token.
//!
//! A device code is short-lived and only useful to the user who started it, so
//! the flows live in process memory, not the database.

use std::collections::HashMap;
use std::sync::Mutex;

use autopilot_contracts::js;
use autopilot_contracts::views::TrackerInEffect;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use super::account::{config_object, load_account, mark_needs_reauthorization, parse_config, parse_oauth_settings, publish, resolve_credential, save_account, scopes_from, text, without_credential, Connection, Env, OAuthSettings};
use super::api::{redact_secrets, Http, Reply, Request, API_VERSION, GITHUB_API_URL};
use super::repos::{list as list_repos, RepositoryList};
use crate::db::node_row;
use crate::domain::ids::new_id;
use crate::domain::project_integrations::{load_project_integration_view, merge_integration_config};

const DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const DEFAULT_DEVICE_CODE_TTL_SECONDS: f64 = 900.0;
const DEFAULT_POLL_INTERVAL_SECONDS: f64 = 5.0;
const SLOW_DOWN_SECONDS: f64 = 5.0;
const EXPIRED_CODE: &str = "The GitHub device code expired before it was approved. Start the connection again.";

/// The tracker as the integration view names it.
pub fn tracker() -> TrackerInEffect {
    TrackerInEffect { provider: "github".into(), label: "GitHub Issues".into() }
}

/// One device-flow attempt.
#[derive(Debug, Clone)]
struct Flow {
    project_id: String,
    integration_id: Option<String>,
    settings: OAuthSettings,
    api_base_url: String,
    device_code: String,
    interval_seconds: f64,
    expires_at_ms: f64,
    config: Map<String, Value>,
}

static FLOWS: Mutex<Option<HashMap<String, Flow>>> = Mutex::new(None);

fn with_flows<T>(change: impl FnOnce(&mut HashMap<String, Flow>) -> T) -> T {
    let mut flows = FLOWS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    change(flows.get_or_insert_with(HashMap::new))
}

fn positive(value: Option<&Value>) -> Option<f64> {
    let number = js::to_number(value);
    (number.is_finite() && number > 0.0).then(|| number.floor())
}

fn oauth_detail(payload: &Value, status: u16) -> String {
    let detail = ["error_description", "error", "message"].iter().map(|key| text(payload.get(*key))).find(|detail| !detail.is_empty()).unwrap_or_else(|| format!("HTTP {status}"));
    js::slice(&redact_secrets(&detail), 0, 240)
}

fn device_code_error(payload: &Value, status: u16) -> String {
    match text(payload.get("error")).as_str() {
        "device_flow_disabled" => "Device Flow is not enabled on the GitHub OAuth App. Enable it in the app settings and try again.".into(),
        "incorrect_client_credentials" => "GitHub rejected GITHUB_OAUTH_CLIENT_ID. Check that it belongs to an OAuth App with Device Flow enabled.".into(),
        _ => oauth_detail(payload, status),
    }
}

async fn post_form(http: &dyn Http, url: String, values: &[(&str, &str)]) -> Result<Reply, String> {
    let request = Request::new("POST", url).header("accept", "application/json").form(values);
    http.send(request).await.map_err(|err| format!("Could not reach GitHub OAuth: {err}"))
}

/// The token GitHub granted.
struct Granted {
    access_token: String,
    scopes: Vec<String>,
    refresh_token: Option<String>,
    expires_in: Option<f64>,
    refresh_token_expires_in: Option<f64>,
}

enum Polled {
    Pending(f64),
    Complete(Granted),
    Error(String),
}

async fn poll_device_token(http: &dyn Http, settings: &OAuthSettings, device_code: &str) -> Result<Polled, String> {
    let reply = post_form(http, format!("{}/login/oauth/access_token", settings.base_url), &[("client_id", &settings.client_id), ("device_code", device_code), ("grant_type", DEVICE_GRANT_TYPE)]).await?;
    let payload = reply.payload();
    let error = text(payload.get("error"));
    Ok(match error.as_str() {
        "authorization_pending" => Polled::Pending(0.0),
        "slow_down" => Polled::Pending(SLOW_DOWN_SECONDS),
        "access_denied" => Polled::Error("GitHub authorization was cancelled.".into()),
        "expired_token" => Polled::Error(EXPIRED_CODE.into()),
        _ if !reply.ok() || !error.is_empty() || text(payload.get("access_token")).is_empty() => Polled::Error(format!("GitHub OAuth failed: {}", oauth_detail(&payload, reply.status))),
        // GitHub App user tokens expire and come with a refresh token; OAuth App tokens usually omit both.
        _ => Polled::Complete(Granted {
            access_token: text(payload.get("access_token")),
            scopes: scopes_from(payload.get("scope")),
            refresh_token: Some(text(payload.get("refresh_token"))).filter(|token| !token.is_empty()),
            expires_in: positive(payload.get("expires_in")),
            refresh_token_expires_in: positive(payload.get("refresh_token_expires_in")),
        }),
    })
}

async fn read_viewer_login(http: &dyn Http, api_base_url: &str, token: &str) -> Result<Option<String>, String> {
    let request = Request::new("GET", format!("{}/user", api_base_url.trim_end_matches('/'))).header("accept", "application/vnd.github+json").header("x-github-api-version", API_VERSION).bearer(token);
    let reply = http.send(request).await.map_err(|err| format!("GitHub authorized the app, but the account could not be read: {err}"))?;
    let payload = reply.payload();
    if !reply.ok() {
        return Err(format!("GitHub authorized the app, but the token could not read the account: {}", oauth_detail(&payload, reply.status)));
    }
    Ok(Some(text(payload.get("login"))).filter(|login| !login.is_empty()))
}

fn token_config(granted: &Granted, login: Option<&str>, now_ms: f64) -> Map<String, Value> {
    let at = |seconds: Option<f64>| seconds.map(|seconds| js::iso_from_ms(now_ms + seconds * 1000.0));
    let config = json!({
        "token": granted.access_token,
        "tokenSource": "oauth",
        "oauthLogin": login,
        "oauthScopes": granted.scopes,
        "oauthConnectedAt": js::iso_from_ms(now_ms),
        // A GitHub App user token expires; without these the stored token would be retried until GitHub answered "Bad credentials".
        "oauthExpiresAt": at(granted.expires_in),
        "oauthRefreshToken": granted.refresh_token,
        "oauthRefreshTokenExpiresAt": at(granted.refresh_token_expires_in),
    });
    config.as_object().cloned().unwrap_or_default()
}

const CONNECTED_STATUS: &str = r#"{"state":"ok","message":null,"auth":"connected","authMessage":null}"#;

/// The device flow and repository discovery for one request.
pub struct OAuth<'a> {
    pub db: &'a PgPool,
    pub http: &'a dyn Http,
    pub env: &'a Env,
    pub now_ms: f64,
}

fn failed(err: sqlx::Error) -> String {
    err.to_string()
}

async fn one(db: &PgPool, sql: &str, binds: &[&str]) -> Result<Option<Map<String, Value>>, String> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_optional(db).await.map_err(failed)?.as_ref().map(node_row))
}

const FIRST_GITHUB: &str = "select * from project_integrations where project_id = $1 and provider = 'github' order by created_at asc limit 1";
const BY_ID: &str = "select * from project_integrations where id = $1 and project_id = $2";

fn row_text(row: &Map<String, Value>, key: &str) -> String {
    js::to_string(row.get(key)).unwrap_or_default()
}

impl OAuth<'_> {
    /// `start`: begin the device flow for one project's connection.
    pub async fn start(&self, project_id: &str, integration_id: Option<&str>, config: Option<&Map<String, Value>>) -> Result<Value, String> {
        let now = self.now_ms;
        with_flows(|flows| flows.retain(|_, flow| flow.expires_at_ms > now));
        if one(self.db, "select id from projects where id = $1", &[project_id]).await?.is_none() {
            return Err("Unknown project".into());
        }
        let integration = match integration_id {
            Some(id) => {
                let row = one(self.db, BY_ID, &[id, project_id]).await?.ok_or("Unknown integration for this project")?;
                if row_text(&row, "provider") != "github" {
                    return Err("This integration is not a GitHub Issues connection".into());
                }
                Some(row)
            }
            None => one(self.db, FIRST_GITHUB, &[project_id]).await?,
        };
        let existing = integration.as_ref().map(|row| config_object(row.get("config").unwrap_or(&Value::Null))).unwrap_or_default();
        let merged = config.map_or_else(|| existing.clone(), |config| merge_integration_config(&existing, config));
        // Validate the form first, so a malformed repository is a save error rather than a token for nothing.
        let parsed = parse_config(&Value::Object(merged.clone()), self.env)?;
        let settings = parse_oauth_settings(self.env, Some(&parsed.api_base_url))?;
        let reply = post_form(self.http, format!("{}/login/device/code", settings.base_url), &[("client_id", &settings.client_id), ("scope", &settings.scope)]).await?;
        let payload = reply.payload();
        if !reply.ok() || text(payload.get("device_code")).is_empty() || text(payload.get("user_code")).is_empty() {
            return Err(format!("GitHub could not start the OAuth device flow: {}", device_code_error(&payload, reply.status)));
        }
        let verification_uri = Some(text(payload.get("verification_uri"))).filter(|uri| !uri.is_empty()).unwrap_or_else(|| format!("{}/login/device", settings.base_url));
        let expires_in = positive(payload.get("expires_in")).unwrap_or(DEFAULT_DEVICE_CODE_TTL_SECONDS);
        let interval = positive(payload.get("interval")).unwrap_or(DEFAULT_POLL_INTERVAL_SECONDS);
        let flow_id = new_id("ghflow");
        let expires_at_ms = now + expires_in * 1000.0;
        let api_base_url = if parsed.api_base_url.is_empty() { GITHUB_API_URL.to_string() } else { parsed.api_base_url.clone() };
        let flow = Flow {
            project_id: project_id.to_string(),
            integration_id: integration.as_ref().map(|row| row_text(row, "id")),
            settings,
            api_base_url,
            device_code: text(payload.get("device_code")),
            interval_seconds: interval,
            expires_at_ms,
            config: merged,
        };
        with_flows(|flows| flows.insert(flow_id.clone(), flow));
        Ok(json!({
            "flowId": flow_id,
            "userCode": text(payload.get("user_code")),
            "verificationUri": verification_uri,
            "expiresAt": js::iso_from_ms(expires_at_ms),
            "intervalSeconds": js::number_value(interval),
        }))
    }

    /// `poll`: ask GitHub whether the user has approved the code yet.
    pub async fn poll(&self, project_id: &str, flow_id: &str) -> Result<Value, String> {
        let flow = with_flows(|flows| flows.get(flow_id).cloned()).filter(|flow| flow.project_id == project_id).ok_or("Unknown or expired GitHub OAuth flow")?;
        if flow.expires_at_ms <= self.now_ms {
            with_flows(|flows| flows.remove(flow_id));
            return Ok(json!({ "state": "error", "error": EXPIRED_CODE }));
        }
        let granted = match poll_device_token(self.http, &flow.settings, &flow.device_code).await? {
            Polled::Pending(slow_down) => {
                let interval = with_flows(|flows| {
                    let stored = flows.get_mut(flow_id).map_or(flow.interval_seconds, |stored| {
                        stored.interval_seconds += slow_down;
                        stored.interval_seconds
                    });
                    stored.max(DEFAULT_POLL_INTERVAL_SECONDS)
                });
                return Ok(json!({ "state": "pending", "intervalSeconds": js::number_value(interval), "expiresAt": js::iso_from_ms(flow.expires_at_ms) }));
            }
            Polled::Error(error) => {
                with_flows(|flows| flows.remove(flow_id));
                return Ok(json!({ "state": "error", "error": error }));
            }
            Polled::Complete(granted) => granted,
        };
        let login = read_viewer_login(self.http, &flow.api_base_url, &granted.access_token).await?;
        let integration_id = self.store_token(&flow, &granted, login.as_deref()).await?;
        publish(self.db, json!({ "id": integration_id })).await.map_err(|err| err.message)?;
        with_flows(|flows| flows.remove(flow_id));
        let view = load_project_integration_view(self.db, &integration_id, &[tracker()]).await.map_err(failed)?;
        Ok(json!({ "state": "complete", "login": login, "scopes": granted.scopes, "integration": view }))
    }

    /// The credential belongs to the GitHub account, not to this project; the
    /// project row keeps its repository settings and uses the shared account.
    async fn store_token(&self, flow: &Flow, granted: &Granted, login: Option<&str>) -> Result<String, String> {
        save_account(self.db, &flow.api_base_url, &token_config(granted, login, self.now_ms)).await.map_err(|err| err.message)?;
        let config = without_credential(&flow.config);
        let update = |id: String, config: Map<String, Value>| async move {
            let updated: Option<String> = sqlx::query_scalar(
                "update project_integrations
                    set config = $3::jsonb, enabled = true,
                        status = coalesce(status, '{}'::jsonb) || $4::jsonb,
                        updated_at = now()
                  where id = $1 and project_id = $2
                  returning id",
            )
            .bind(id)
            .bind(&flow.project_id)
            .bind(Value::Object(config))
            .bind(serde_json::from_str::<Value>(CONNECTED_STATUS).unwrap_or_default())
            .fetch_optional(self.db)
            .await
            .map_err(failed)?;
            Ok::<Option<String>, String>(updated)
        };
        if let Some(id) = &flow.integration_id {
            return update(id.clone(), config).await?.ok_or_else(|| "The integration was removed before authorization completed".to_string());
        }
        // A connection created while the browser flow was open is updated
        // rather than violating the project/provider/name uniqueness.
        if let Some(raced) = one(self.db, FIRST_GITHUB, &[&flow.project_id]).await? {
            let mut merged = config_object(raced.get("config").unwrap_or(&Value::Null));
            merged.extend(config.clone());
            if let Some(id) = update(row_text(&raced, "id"), without_credential(&merged)).await? {
                return Ok(id);
            }
        }
        let created: Option<String> = sqlx::query_scalar("insert into project_integrations (id, project_id, provider, name, enabled, config, status) values ($1, $2, 'github', 'GitHub Issues', true, $3::jsonb, $4::jsonb) returning id")
            .bind(new_id("int"))
            .bind(&flow.project_id)
            .bind(Value::Object(config))
            .bind(serde_json::from_str::<Value>(CONNECTED_STATUS).unwrap_or_default())
            .fetch_optional(self.db)
            .await
            .map_err(failed)?;
        created.ok_or_else(|| "Could not save the GitHub Issues connection".to_string())
    }

    /// `listRepositories`: repositories the stored credential can link, so the
    /// browser never sends a repository string (or a token) itself. A project
    /// without its own connection lists through the shared account.
    pub async fn list_repositories(&self, project_id: &str, integration_id: Option<&str>, query: Option<&str>) -> Result<RepositoryList, super::api::GithubError> {
        let error = |message: &str| super::api::GithubError::new(message);
        let integration = match integration_id {
            Some(id) => one(self.db, BY_ID, &[id, project_id]).await.map_err(|err| error(&err))?,
            None => one(self.db, FIRST_GITHUB, &[project_id]).await.map_err(|err| error(&err))?,
        };
        if integration_id.is_some() && integration.is_none() {
            return Err(error("Unknown integration for this project"));
        }
        if integration.as_ref().is_some_and(|row| row_text(row, "provider") != "github") {
            return Err(error("This integration is not a GitHub Issues connection"));
        }
        let connection = integration.as_ref().map(|row| Connection { id: row_text(row, "id"), config: row.get("config").cloned().unwrap_or(Value::Null) });
        let config = resolve_credential(self.db, connection.as_ref(), self.http, self.env, self.now_ms).await?;
        if config.token.is_empty() {
            return Err(error("Connect GitHub before choosing a repository."));
        }
        match list_repos(self.http, &config.credential(), query, None).await {
            Err(err) if err.auth => {
                if let Some(connection) = &connection {
                    mark_needs_reauthorization(self.db, &connection.id, &err.message).await?;
                }
                Err(err)
            }
            listed => listed,
        }
    }

    /// `account`: the install's connected GitHub account, without its token.
    pub async fn account(&self) -> Result<Value, String> {
        let Some(account) = load_account(self.db, GITHUB_API_URL).await.map_err(|err| err.message)? else { return Ok(Value::Null) };
        let config = parse_config(&Value::Object(account), self.env)?;
        Ok(json!({ "login": config.oauth_login, "scopes": config.oauth_scopes, "missingScopes": config.oauth_missing_scopes }))
    }
}
