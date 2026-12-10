//! Signing in to a project's MCP server with OAuth: standard MCP
//! authorization, for any server that offers it, and keeping the sign-in
//! alive: a token close to expiry is renewed with its refresh token when a run
//! is leased it and on a poll (`renew_mcp_oauth_tokens`), so a granted
//! server's tools keep reaching the agents it is granted to.
//!
//! 1. Discovery: the server's 401 names its protected-resource metadata
//!    (RFC 9728), or it is at the well-known path; that names the
//!    authorization server, whose metadata (RFC 8414 or OpenID) gives the
//!    endpoints. Without metadata the spec's default endpoints are used.
//! 2. Registration: dynamic client registration (RFC 7591) as a public
//!    client, or the client id the user gave.
//! 3. Sign-in: authorization code with PKCE (S256) and the server as the
//!    `resource` (RFC 8707); the browser returns to the app's loopback
//!    listener or to this server's callback.
//! 4. Renewal: the `refresh_token` grant. A refusal that only a new sign-in
//!    can fix marks the server as needing one; an unreachable authorization
//!    server leaves the tokens for the next try.
//!
//! Tokens and the client registration are one value in the project credential
//! store (`project_mcp_oauth_key`); they never appear in a view or an error.

use std::time::Duration;

use anyhow::{Context, Result};
use autopilot_contracts::js;
use autopilot_contracts::project_mcps::project_mcp_oauth_key;
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row};
use url::Url;

use crate::domain::configuration::{delete_project_value, load_project_value, store_project_value};

pub const MCP_OAUTH_CALLBACK_PATH: &str = "/api/mcp-oauth/callback";

const FLOW_TTL_MS: f64 = 10.0 * 60.0 * 1000.0;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CLIENT_NAME: &str = "Autopilot";
const ERROR_MAX: usize = 300;
/// A token this close to expiry is renewed before a run is given it.
pub const RENEW_MARGIN_MS: f64 = 5.0 * 60.0 * 1000.0;
/// Token-endpoint errors that mean the grant is gone and only a new sign-in helps.
const REAUTHORIZE_ERRORS: [&str; 4] = ["invalid_grant", "invalid_client", "unauthorized_client", "invalid_scope"];

/// The stored tokens and registration are removed, and the server waits for a sign-in.
pub async fn forget_mcp_oauth(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from project_mcp_oauth_flows where mcp_id = $1 and project_id = $2")
        .bind(mcp_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
    needs_sign_in(tx, project_id, mcp_id, None).await
}

/// The server needs a new sign-in: its tokens are gone and the tab says why.
async fn needs_sign_in(tx: &mut PgConnection, project_id: &str, mcp_id: &str, error: Option<&str>) -> sqlx::Result<()> {
    delete_project_value(tx, project_id, &project_mcp_oauth_key(mcp_id)).await?;
    sqlx::query(
        "update project_mcp_servers
            set oauth_connected = false, oauth_error = $3, oauth_expires_at = null, updated_at = now()
          where id = $1 and project_id = $2",
    )
    .bind(mcp_id)
    .bind(project_id)
    .bind(error.map(clip))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

fn clip(text: &str) -> String {
    if js::length(text) > ERROR_MAX {
        format!("{}…", js::truncate(text, ERROR_MAX - 1))
    } else {
        text.to_string()
    }
}

fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    bytes
}

/// A PKCE verifier and its S256 challenge.
fn pkce_pair() -> (String, String) {
    let verifier = base64url(&random_bytes(32));
    let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

#[derive(Debug, Default, PartialEq)]
struct Challenge {
    resource_metadata: Option<String>,
    scope: Option<String>,
}

/// The `resource_metadata` and `scope` a 401's `WWW-Authenticate: Bearer …` names.
fn bearer_challenge(header: Option<&str>) -> Challenge {
    static BEARER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^\s*bearer\b").unwrap());
    static PARAM: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)([a-z_]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^\s,]+))"#).unwrap());
    static ESCAPE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\\(.)").unwrap());
    let Some(header) = header.filter(|header| BEARER.is_match(header)) else { return Challenge::default() };
    let mut params: Map<String, Value> = Map::new();
    for captures in PARAM.captures_iter(header) {
        let raw = captures.get(2).or_else(|| captures.get(3)).map_or("", |m| m.as_str());
        params.insert(captures[1].to_lowercase(), json!(ESCAPE.replace_all(raw, "$1")));
    }
    let text = |key: &str| params.get(key).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_string);
    Challenge { resource_metadata: text("resource_metadata"), scope: text("scope") }
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

fn trimmed_path(url: &Url) -> String {
    url.path().trim_end_matches('/').to_string()
}

/// The well-known URLs to try for `suffix` at `url`, path-aware first (RFC 8414 §3, RFC 9728 §3).
fn well_known_urls(url: &str, suffix: &str) -> Result<Vec<String>> {
    let parsed = Url::parse(url).with_context(|| format!("Invalid URL: {url}"))?;
    let path = trimmed_path(&parsed);
    let mut urls = Vec::new();
    if !path.is_empty() {
        urls.push(format!("{}/.well-known/{suffix}{path}", origin(&parsed)));
    }
    urls.push(format!("{}/.well-known/{suffix}", origin(&parsed)));
    Ok(urls)
}

/// The server's canonical URL as a `resource`: no fragment, and no lone trailing slash.
fn canonical_resource(url: &str) -> Result<String> {
    let mut parsed = Url::parse(url).with_context(|| format!("Invalid URL: {url}"))?;
    parsed.set_fragment(None);
    let text = parsed.to_string();
    let no_search = parsed.query().is_none_or(str::is_empty);
    Ok(if parsed.path() == "/" && no_search { text.strip_suffix('/').unwrap_or(&text).to_string() } else { text })
}

/// A JSON object body, or `None`.
async fn read_json(response: reqwest::Response) -> Option<Map<String, Value>> {
    let text = response.text().await.ok()?;
    match serde_json::from_str(&text).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// The first of `urls` that answers 200 with a JSON object.
async fn first_json(urls: &[String]) -> Option<Map<String, Value>> {
    for url in urls {
        let answer = crate::http::client().get(url).header("accept", "application/json").timeout(REQUEST_TIMEOUT).send().await;
        if let Ok(response) = answer {
            if response.status().is_success() {
                if let Some(body) = read_json(response).await {
                    return Some(body);
                }
            }
        }
    }
    None
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// What discovery found: the authorization server's endpoints and what to ask it for.
#[derive(Debug, Clone, PartialEq)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    resource: String,
    scope: Option<String>,
}

/// `discoverOAuth`: how `server_url` is authorized. Refuses an authorization
/// server that says it does not do PKCE with S256.
async fn discover(server_url: &str) -> Result<Result<Discovery, String>> {
    let probe = crate::http::client()
        .post(server_url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": CLIENT_NAME, "version": "1" } },
            })
            .to_string(),
        )
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await;
    let challenge = match probe {
        Ok(response) => bearer_challenge(response.headers().get("www-authenticate").and_then(|value| value.to_str().ok())),
        Err(_) => return Ok(Err("The MCP server did not answer. Check its URL and that it is running.".into())),
    };
    let mut locations = Vec::new();
    if let Some(named) = &challenge.resource_metadata {
        let base = Url::parse(server_url).with_context(|| format!("Invalid URL: {server_url}"))?;
        locations.push(base.join(named).with_context(|| format!("Invalid URL: {named}"))?.to_string());
    }
    locations.extend(well_known_urls(server_url, "oauth-protected-resource")?);
    let resource_metadata = first_json(&locations).await;
    let server_origin = origin(&Url::parse(server_url)?);
    let issuer = text(strings(resource_metadata.as_ref().and_then(|meta| meta.get("authorization_servers"))).first().map(|first| json!(first)).as_ref())
        .unwrap_or(server_origin);
    let issuer_url = Url::parse(&issuer).with_context(|| format!("Invalid URL: {issuer}"))?;
    let issuer_path = trimmed_path(&issuer_url);
    let mut candidates = well_known_urls(&issuer, "oauth-authorization-server")?;
    candidates.extend(well_known_urls(&issuer, "openid-configuration")?);
    if !issuer_path.is_empty() {
        candidates.push(format!("{}{issuer_path}/.well-known/openid-configuration", origin(&issuer_url)));
    }
    let metadata = first_json(&candidates).await;
    let endpoint = |key: &str, fallback: &str| match &metadata {
        Some(meta) => text(meta.get(key)),
        None => Some(format!("{}{fallback}", origin(&issuer_url))),
    };
    let (Some(authorization_endpoint), Some(token_endpoint)) = (endpoint("authorization_endpoint", "/authorize"), endpoint("token_endpoint", "/token")) else {
        return Ok(Err("The server's authorization server does not publish where to sign in.".into()));
    };
    let methods = strings(metadata.as_ref().and_then(|meta| meta.get("code_challenge_methods_supported")));
    if !methods.is_empty() && !methods.iter().any(|method| method == "S256") {
        return Ok(Err("The server's authorization server does not support PKCE (S256), which MCP sign-in requires.".into()));
    }
    let supported = strings(resource_metadata.as_ref().and_then(|meta| meta.get("scopes_supported"))).join(" ");
    let scope = challenge.scope.or((!supported.is_empty()).then_some(supported));
    let resource = match text(resource_metadata.as_ref().and_then(|meta| meta.get("resource"))) {
        Some(resource) => resource,
        None => canonical_resource(server_url)?,
    };
    Ok(Ok(Discovery {
        issuer,
        authorization_endpoint,
        token_endpoint,
        registration_endpoint: endpoint("registration_endpoint", "/register"),
        resource,
        scope,
    }))
}

/// `oauthClient`: the user's client id, the one registered before for this
/// redirect, or a new dynamic registration.
async fn oauth_client(
    discovery: &Discovery,
    redirect_uri: &str,
    client_id: Option<&str>,
    previous: Option<Map<String, Value>>,
    server_name: &str,
) -> Result<Map<String, Value>, String> {
    let mut client = Map::new();
    client.insert("issuer".into(), json!(discovery.issuer));
    client.insert("authorizationEndpoint".into(), json!(discovery.authorization_endpoint));
    client.insert("tokenEndpoint".into(), json!(discovery.token_endpoint));
    client.insert("redirectUri".into(), json!(redirect_uri));
    client.insert("resource".into(), json!(discovery.resource));
    if let Some(scope) = &discovery.scope {
        client.insert("scope".into(), json!(scope));
    }
    if let Some(client_id) = client_id.map(js::trim).filter(|id| !id.is_empty()) {
        client.insert("clientId".into(), json!(client_id));
        client.insert("authMethod".into(), json!("none"));
        client.insert("registered".into(), json!(false));
        return Ok(client);
    }
    if let Some(mut previous) = previous {
        let reusable = js::truthy(previous.get("registered"))
            && previous.get("issuer") == Some(&json!(discovery.issuer))
            && previous.get("redirectUri") == Some(&json!(redirect_uri));
        if reusable {
            previous.extend(client);
            return Ok(previous);
        }
    }
    let Some(registration_endpoint) = &discovery.registration_endpoint else {
        return Err(format!(
            "{server_name} does not offer dynamic client registration. Add the OAuth client id its provider issued to the server, then sign in."
        ));
    };
    let mut registration = json!({
        "client_name": CLIENT_NAME,
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if let Some(scope) = &discovery.scope {
        registration["scope"] = json!(scope);
    }
    let sent = crate::http::client()
        .post(registration_endpoint)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(registration.to_string())
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await;
    let Ok(response) = sent else { return Err("The authorization server did not answer the client registration.".into()) };
    let status = response.status();
    let body = read_json(response).await;
    let field = |key: &str| text(body.as_ref().and_then(|body| body.get(key)));
    let registered_id = field("client_id").filter(|_| status.is_success());
    let Some(registered_id) = registered_id else {
        let reason = field("error_description").or_else(|| field("error")).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return Err(clip(&format!("The authorization server refused to register Autopilot: {reason}")));
    };
    let secret = field("client_secret");
    let method = field("token_endpoint_auth_method").unwrap_or_else(|| if secret.is_some() { "client_secret_basic" } else { "none" }.into());
    client.insert("clientId".into(), json!(registered_id));
    if let Some(secret) = secret {
        client.insert("clientSecret".into(), json!(secret));
    }
    client.insert("authMethod".into(), json!(method));
    client.insert("registered".into(), json!(true));
    Ok(client)
}

fn field<'a>(client: &'a Map<String, Value>, key: &str) -> &'a str {
    client.get(key).and_then(Value::as_str).unwrap_or("undefined")
}

/// `authorizationUrl`: each parameter set as `URLSearchParams#set` does.
fn authorization_url(client: &Map<String, Value>, state: &str, challenge: &str) -> Result<String> {
    let mut url = Url::parse(field(client, "authorizationEndpoint")).context("Invalid URL")?;
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let mut set = |name: &str, value: &str| match pairs.iter().position(|(key, _)| key == name) {
        Some(first) => {
            pairs[first].1 = value.to_string();
            let mut index = 0;
            pairs.retain(|(key, _)| {
                index += 1;
                index - 1 == first || key != name
            });
        }
        None => pairs.push((name.to_string(), value.to_string())),
    };
    set("response_type", "code");
    set("client_id", field(client, "clientId"));
    set("redirect_uri", field(client, "redirectUri"));
    set("code_challenge", challenge);
    set("code_challenge_method", "S256");
    set("state", state);
    set("resource", field(client, "resource"));
    if let Some(scope) = client.get("scope").and_then(Value::as_str).filter(|scope| !scope.is_empty()) {
        set("scope", scope);
    }
    let query = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(&pairs).finish();
    url.set_query(Some(&query));
    Ok(url.to_string())
}

/// Why a token request gave no tokens, and whether only a new sign-in helps.
#[derive(Debug, PartialEq)]
struct TokenRefusal {
    error: String,
    reauthorize: bool,
}

/// `tokenRequest`: one grant at the client's token endpoint, authenticated as
/// the client registered. The answer is the record to store: a renewal that
/// names no new refresh token keeps `previous_refresh`.
async fn token_request(client: &Map<String, Value>, params: &[(&str, &str)], previous_refresh: Option<&str>) -> Result<Map<String, Value>, TokenRefusal> {
    let client_id = field(client, "clientId");
    let secret = client.get("clientSecret").and_then(Value::as_str).filter(|secret| !secret.is_empty());
    let posts_secret = field(client, "authMethod") == "client_secret_post";
    let body = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.extend_pairs(params).append_pair("client_id", client_id).append_pair("resource", field(client, "resource"));
        if let (Some(secret), true) = (secret, posts_secret) {
            form.append_pair("client_secret", secret);
        }
        form.finish()
    };
    let mut request = crate::http::client()
        .post(field(client, "tokenEndpoint"))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json");
    if let (Some(secret), false) = (secret, posts_secret) {
        let pair = format!("{}:{}", crate::auth::encode_uri_component(client_id), crate::auth::encode_uri_component(secret));
        request = request.header("authorization", format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair)));
    }
    let sent = request.body(body).timeout(REQUEST_TIMEOUT).send().await;
    let Ok(response) = sent else { return Err(TokenRefusal { error: "The authorization server did not answer.".into(), reauthorize: false }) };
    let status = response.status();
    let body = read_json(response).await.unwrap_or_default();
    let access_token = text(body.get("access_token")).filter(|_| status.is_success());
    let Some(access_token) = access_token else {
        let code = text(body.get("error"));
        let reason = text(body.get("error_description")).or_else(|| code.clone()).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        let reauthorize = code.is_some_and(|code| REAUTHORIZE_ERRORS.contains(&code.as_str())) || status.as_u16() == 401;
        return Err(TokenRefusal { error: clip(&reason), reauthorize });
    };
    let mut record = Map::new();
    record.insert("client".into(), Value::Object(client.clone()));
    record.insert("accessToken".into(), json!(access_token));
    if let Some(refresh) = text(body.get("refresh_token")).or_else(|| previous_refresh.map(str::to_string)) {
        record.insert("refreshToken".into(), json!(refresh));
    }
    let expires_in = js::to_number(body.get("expires_in"));
    if expires_in.is_finite() && expires_in > 0.0 {
        record.insert("expiresAt".into(), js::number_value(js::now_ms() + expires_in * 1000.0));
    }
    Ok(record)
}

/// `exchangeCode`: the authorization code for tokens, or why not.
async fn exchange_code(client: &Map<String, Value>, code: &str, verifier: &str) -> Result<Map<String, Value>, String> {
    let params = [("grant_type", "authorization_code"), ("code", code), ("redirect_uri", field(client, "redirectUri")), ("code_verifier", verifier)];
    token_request(client, &params, None).await.map_err(|refused| refused.error)
}

/// `refreshTokens`: new tokens for a stored record, or why not.
async fn refresh_tokens(record: &Map<String, Value>) -> Result<Map<String, Value>, TokenRefusal> {
    let Some(refresh) = record.get("refreshToken").and_then(Value::as_str).filter(|token| !token.is_empty()) else {
        return Err(TokenRefusal { error: "The sign-in expired and the server gave no way to renew it.".into(), reauthorize: true });
    };
    let client = record.get("client").and_then(Value::as_object).cloned().unwrap_or_default();
    token_request(&client, &[("grant_type", "refresh_token"), ("refresh_token", refresh)], Some(refresh)).await
}

/// The stored tokens and client registration, when they are complete.
async fn load_record(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    let value = load_project_value(tx, project_id, &project_mcp_oauth_key(mcp_id)).await?;
    let record = value.and_then(|value| serde_json::from_str::<Value>(&value).ok()).and_then(|record| match record {
        Value::Object(record) => Some(record),
        _ => None,
    });
    Ok(record.filter(|record| js::truthy(record.get("client")) && record.get("accessToken").is_some_and(Value::is_string)))
}

/// Keep new tokens. A new sign-in also clears the last run's report, which
/// was about the old one; a renewal keeps it.
async fn save_record(tx: &mut PgConnection, project_id: &str, mcp_id: &str, record: &Map<String, Value>, signed_in: bool) -> sqlx::Result<()> {
    store_project_value(tx, project_id, &project_mcp_oauth_key(mcp_id), &Value::Object(record.clone()).to_string(), "oauth").await?;
    let expires_at = record.get("expiresAt").and_then(Value::as_f64).map(|ms| js::iso_from_ms(ms.trunc()));
    sqlx::query(
        "update project_mcp_servers
            set oauth_connected = true, oauth_error = null, oauth_expires_at = $3::timestamptz, updated_at = now(),
                last_error = case when $4 then null else last_error end,
                last_checked_at = case when $4 then null else last_checked_at end
          where id = $1 and project_id = $2",
    )
    .bind(mcp_id)
    .bind(project_id)
    .bind(expires_at)
    .bind(signed_in)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// What a run start gets for one OAuth server.
#[derive(Debug, PartialEq)]
pub enum McpAccessToken {
    /// The stored token, still good.
    Current(String),
    /// A token renewed just now.
    Renewed(String),
    /// No sign-in, or the server refused to renew it: the server now needs a new one.
    SignInNeeded,
    /// The authorization server could not renew an expired token now; the next try may.
    Unrenewed,
}

impl McpAccessToken {
    pub fn token(self) -> Option<String> {
        match self {
            McpAccessToken::Current(token) | McpAccessToken::Renewed(token) => Some(token),
            McpAccessToken::SignInNeeded | McpAccessToken::Unrenewed => None,
        }
    }

    /// Whether finding it changed what the MCPs tab shows.
    pub fn changed(&self) -> bool {
        matches!(self, McpAccessToken::Renewed(_) | McpAccessToken::SignInNeeded)
    }
}

/// `mcpAccessToken`: a valid access token for a run starting now, renewed
/// first when it is close to expiry. A refused renewal marks the server as
/// needing a sign-in; an unreachable authorization server leaves the tokens
/// for the next try.
pub async fn mcp_access_token(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<McpAccessToken> {
    let Some(record) = load_record(tx, project_id, mcp_id).await? else { return Ok(McpAccessToken::SignInNeeded) };
    let token = record.get("accessToken").and_then(Value::as_str).unwrap_or_default().to_string();
    let Some(expires_at) = record.get("expiresAt").and_then(Value::as_f64) else { return Ok(McpAccessToken::Current(token)) };
    if expires_at - js::now_ms() > RENEW_MARGIN_MS {
        return Ok(McpAccessToken::Current(token));
    }
    match refresh_tokens(&record).await {
        Ok(renewed) => {
            save_record(tx, project_id, mcp_id, &renewed, false).await?;
            let token = renewed.get("accessToken").and_then(Value::as_str).unwrap_or_default().to_string();
            Ok(McpAccessToken::Renewed(token))
        }
        Err(refused) if refused.reauthorize => {
            needs_sign_in(tx, project_id, mcp_id, Some(&format!("The sign-in could not be renewed: {} Sign in again.", refused.error))).await?;
            Ok(McpAccessToken::SignInNeeded)
        }
        // Still valid for a little while: use it rather than leave the server out.
        Err(_) if expires_at > js::now_ms() => Ok(McpAccessToken::Current(token)),
        Err(_) => Ok(McpAccessToken::Unrenewed),
    }
}

/// `renewMcpOAuthTokens`: renew every signed-in server's tokens that are close
/// to expiry, so a server whose refresh token was revoked shows that it needs
/// a sign-in before a run finds out. Answers whether any server's state changed.
pub async fn renew_mcp_oauth_tokens(db: &PgPool) -> sqlx::Result<bool> {
    let due: Vec<(String, String)> = sqlx::query_as(
        "select id, project_id from project_mcp_servers
          where auth = 'oauth' and oauth_connected = true
            and oauth_expires_at is not null and oauth_expires_at < now() + make_interval(secs => $1::double precision / 1000)",
    )
    .bind(RENEW_MARGIN_MS)
    .fetch_all(db)
    .await?;
    let mut changed = false;
    let mut conn = db.acquire().await?;
    for (mcp_id, project_id) in due {
        changed |= mcp_access_token(&mut conn, &project_id, &mcp_id).await?.changed();
    }
    Ok(changed)
}

/// Renew the servers' sign-ins every minute while the server runs, and tell
/// the clients when a server's state changed.
pub fn start_renewing(db: PgPool) {
    const EVERY: Duration = Duration::from_secs(60);
    crate::profile_scope::spawn(async move {
        let mut ticks = tokio::time::interval(EVERY);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            let renewed = async {
                if renew_mcp_oauth_tokens(&db).await? {
                    crate::stream::publish_hint(&mut *db.acquire().await?, autopilot_contracts::stream::StreamHintKind::Projects).await?;
                }
                anyhow::Ok(())
            };
            if let Err(err) = renewed.await {
                eprintln!("[server] MCP sign-in renewal failed: {err:#}");
            }
        }
    });
}

/// The redirect URI for a server reached at `api_url`, or `None` for an address that is not http(s).
fn callback_url(api_url: &str) -> Option<String> {
    let parsed = Url::parse(js::trim(api_url)).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    Some(format!("{}{}{MCP_OAUTH_CALLBACK_PATH}", origin(&parsed), trimmed_path(&parsed)))
}

/// A loopback host, which providers let a redirect reach over plain http (RFC 8252 §7.3).
fn loopback_host(hostname: &str) -> bool {
    let host = hostname.to_lowercase();
    host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1" || host == "[::1]"
}

/// Whether providers accept `uri` as a redirect: https, or http on a loopback host.
fn accepted_redirect(uri: &str) -> bool {
    let Ok(parsed) = Url::parse(uri) else { return false };
    if !parsed.username().is_empty() || parsed.password().is_some_and(|p| !p.is_empty()) || parsed.fragment().is_some_and(|f| !f.is_empty()) {
        return false;
    }
    parsed.scheme() == "https" || (parsed.scheme() == "http" && parsed.host_str().is_some_and(loopback_host))
}

/// `oauthRedirect`: the client's loopback listener when it has one, else this
/// server's own callback when providers accept it, else why there is none.
fn oauth_redirect(api_url: &str, redirect_uri: Option<&str>) -> Result<String, String> {
    if let Some(loopback) = redirect_uri.map(js::trim).filter(|uri| !uri.is_empty()) {
        return if accepted_redirect(loopback) {
            Ok(loopback.to_string())
        } else {
            Err("The sign-in must return to an https address or to localhost.".into())
        };
    }
    let Some(own) = callback_url(api_url) else { return Err("Use the http:// or https:// address of this API.".into()) };
    if accepted_redirect(&own) {
        return Ok(own);
    }
    let reached = Url::parse(&own).map(|url| origin(&url)).unwrap_or_default();
    Err(format!(
        "Sign-in providers return only to an https address or to localhost, and this API is reached at {reached}. Sign in from the Autopilot app, or serve the API over https, then sign in again."
    ))
}

async fn record_error(db: &PgPool, mcp_id: &str, error: &str) -> sqlx::Result<()> {
    sqlx::query("update project_mcp_servers set oauth_error = $2, updated_at = now() where id = $1").bind(mcp_id).bind(error).execute(db).await?;
    Ok(())
}

/// The client a server registered before, so a new sign-in can reuse it.
async fn load_client(db: &PgPool, project_id: &str, mcp_id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    let mut conn = db.acquire().await?;
    let value = load_project_value(&mut conn, project_id, &project_mcp_oauth_key(mcp_id)).await?;
    Ok(value.and_then(|value| serde_json::from_str::<Value>(&value).ok()).and_then(|record| record.get("client")?.as_object().cloned()))
}

/// `startMcpOAuth`: discover, register, and remember the flow under a
/// single-use state. The answer is the URL the browser opens. A redirect
/// providers would refuse is refused before the browser opens, and the
/// server shows why.
pub async fn start(db: &PgPool, project_id: &str, mcp_id: &str, api_url: &str, redirect_uri: Option<&str>) -> Result<Result<String, String>> {
    let row = sqlx::query("select * from project_mcp_servers where id = $1 and project_id = $2").bind(mcp_id).bind(project_id).fetch_optional(db).await?;
    let Some(row) = row else { return Ok(Err("Unknown MCP server".into())) };
    let name: String = row.try_get("name")?;
    let url: Option<String> = row.try_get("url")?;
    let auth: Option<String> = row.try_get("auth")?;
    let transport: Option<String> = row.try_get("transport")?;
    let Some(server_url) = url.filter(|url| !url.is_empty()).filter(|_| auth.as_deref() == Some("oauth") && transport.as_deref() == Some("http")) else {
        return Ok(Err(format!("{name} does not sign in with OAuth.")));
    };
    let redirect_uri = match oauth_redirect(api_url, redirect_uri) {
        Ok(uri) => uri,
        Err(error) => {
            record_error(db, mcp_id, &clip(&error)).await?;
            return Ok(Err(error));
        }
    };
    let discovery = match discover(&server_url).await? {
        Ok(discovery) => discovery,
        Err(error) => return Ok(Err(error)),
    };
    let client_id: Option<String> = row.try_get("oauth_client_id")?;
    let previous = load_client(db, project_id, mcp_id).await?;
    let client = match oauth_client(&discovery, &redirect_uri, client_id.as_deref(), previous, &name).await {
        Ok(client) => client,
        Err(error) => {
            record_error(db, mcp_id, &error).await?;
            return Ok(Err(error));
        }
    };
    let state = base64url(&random_bytes(24));
    let (verifier, challenge) = pkce_pair();
    sqlx::query("delete from project_mcp_oauth_flows where expires_at < now()").execute(db).await?;
    sqlx::query(
        "insert into project_mcp_oauth_flows (state, project_id, mcp_id, verifier, redirect_uri, client, expires_at)
         values ($1,$2,$3,$4,$5,$6::jsonb,$7::timestamptz)",
    )
    .bind(&state)
    .bind(project_id)
    .bind(mcp_id)
    .bind(&verifier)
    .bind(&redirect_uri)
    .bind(Value::Object(client.clone()))
    .bind(js::iso_from_ms(js::now_ms() + FLOW_TTL_MS))
    .execute(db)
    .await?;
    Ok(Ok(authorization_url(&client, &state, &challenge)?))
}

/// What the browser brought back to the callback.
#[derive(Debug, Default)]
pub struct CallbackQuery {
    pub state: Option<String>,
    pub code: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// `finishMcpOAuth`: the state is used once (the flow is removed before its
/// code is exchanged, so a replayed callback finds nothing). Answers the
/// server's name, or why the sign-in did not complete.
pub async fn finish(db: &PgPool, query: &CallbackQuery) -> Result<Result<String, String>> {
    let Some(state) = query.state.as_deref().map(js::trim).filter(|state| !state.is_empty()) else {
        return Ok(Err("This sign-in link is incomplete. Start the sign-in again from the MCPs tab.".into()));
    };
    let flow = sqlx::query("delete from project_mcp_oauth_flows where state = $1 returning *, expires_at < now() as expired")
        .bind(state)
        .fetch_optional(db)
        .await?;
    let Some(flow) = flow.filter(|flow| !flow.try_get::<bool, _>("expired").unwrap_or(true)) else {
        return Ok(Err("This sign-in has expired or was already used. Start it again from the MCPs tab.".into()));
    };
    let project_id: String = flow.try_get("project_id")?;
    let mcp_id: String = flow.try_get("mcp_id")?;
    let name: Option<String> = sqlx::query_scalar("select name from project_mcp_servers where id = $1").bind(&mcp_id).fetch_optional(db).await?;
    let name = name.unwrap_or_else(|| "The MCP server".into());
    let code = query.code.as_deref().filter(|code| !code.is_empty());
    let refused = query.error.as_deref().filter(|error| !error.is_empty());
    let failure = match (refused, code) {
        (None, Some(code)) => {
            let client = crate::db::stored_object(flow.try_get("client")?);
            let verifier: String = flow.try_get("verifier")?;
            match exchange_code(&client, code, &verifier).await {
                Ok(record) => {
                    save_signed_in(db, &project_id, &mcp_id, &record).await?;
                    return Ok(Ok(name));
                }
                Err(error) => format!("The sign-in could not be completed: {error}"),
            }
        }
        (Some("access_denied"), _) => "The sign-in was cancelled.".into(),
        _ => clip(query.error_description.as_deref().or(query.error.as_deref()).unwrap_or("The sign-in returned no code.")),
    };
    record_error(db, &mcp_id, &clip(&failure)).await?;
    Ok(Err(failure))
}

async fn save_signed_in(db: &PgPool, project_id: &str, mcp_id: &str, record: &Map<String, Value>) -> sqlx::Result<()> {
    save_record(&mut *db.acquire().await?, project_id, mcp_id, record, true).await
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// The page the browser shows after the callback.
pub fn callback_page(result: &Result<String, String>) -> String {
    let (heading, body) = match result {
        Ok(name) => (format!("{name} is connected"), "You can close this tab and return to Autopilot.".to_string()),
        Err(error) => ("Sign-in did not complete".to_string(), error.clone()),
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\n<style>body{{font:15px/1.5 -apple-system,system-ui,sans-serif;margin:15vh auto;max-width:28rem;padding:0 1rem;color:#1d1d1f}}h1{{font-size:20px}}</style>\n</head><body><h1>{}</h1><p>{}</p></body></html>",
        escape_html(&heading),
        escape_html(&heading),
        escape_html(&body)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bearer_challenge_names_its_metadata_and_scope() {
        let header = r#"Bearer realm="mcp", resource_metadata="https://x.test/.well-known/oauth-protected-resource", scope="read write""#;
        assert_eq!(
            bearer_challenge(Some(header)),
            Challenge { resource_metadata: Some("https://x.test/.well-known/oauth-protected-resource".into()), scope: Some("read write".into()) }
        );
        assert_eq!(bearer_challenge(Some(r#"Bearer scope=a\"b"#)).scope.as_deref(), Some(r#"a"b"#));
        assert_eq!(bearer_challenge(Some(r#"Bearer scope="a\"b""#)).scope.as_deref(), Some(r#"a"b"#));
        assert_eq!(bearer_challenge(Some(r#"Basic realm="x""#)), Challenge::default());
        assert_eq!(bearer_challenge(None), Challenge::default());
    }

    #[test]
    fn well_known_locations_try_the_path_first() {
        assert_eq!(
            well_known_urls("https://mcp.test/v1/mcp/", "oauth-protected-resource").unwrap(),
            vec!["https://mcp.test/.well-known/oauth-protected-resource/v1/mcp", "https://mcp.test/.well-known/oauth-protected-resource"]
        );
        assert_eq!(well_known_urls("http://127.0.0.1:9/", "x").unwrap(), vec!["http://127.0.0.1:9/.well-known/x"]);
    }

    #[test]
    fn a_resource_drops_its_fragment_and_a_lone_slash() {
        assert_eq!(canonical_resource("https://mcp.test/#x").unwrap(), "https://mcp.test");
        assert_eq!(canonical_resource("https://mcp.test/mcp/").unwrap(), "https://mcp.test/mcp/");
        assert_eq!(canonical_resource("https://mcp.test/?a=1").unwrap(), "https://mcp.test/?a=1");
    }

    #[test]
    fn redirects_go_to_https_or_a_loopback_host() {
        assert!(accepted_redirect("https://autopilot.example.com/api/mcp-oauth/callback"));
        assert!(accepted_redirect("http://localhost:4567/callback"));
        assert!(accepted_redirect("http://[::1]:4567/callback"));
        assert!(accepted_redirect("http://app.localhost/callback"));
        assert!(!accepted_redirect("http://autopilot.lan/callback"));
        assert!(!accepted_redirect("https://user:pw@x.test/callback"));
        assert!(!accepted_redirect("https://x.test/callback#frag"));
        assert_eq!(oauth_redirect("http://127.0.0.1:3001/", None).unwrap(), "http://127.0.0.1:3001/api/mcp-oauth/callback");
        assert_eq!(oauth_redirect("http://x", Some("http://localhost:9/cb")).unwrap(), "http://localhost:9/cb");
        assert_eq!(oauth_redirect("http://x", Some("http://lan:9/cb")).unwrap_err(), "The sign-in must return to an https address or to localhost.");
        assert_eq!(oauth_redirect("ftp://x", None).unwrap_err(), "Use the http:// or https:// address of this API.");
        assert!(oauth_redirect("http://autopilot.lan:3001", None).unwrap_err().contains("this API is reached at http://autopilot.lan:3001."));
    }

    #[test]
    fn the_authorization_url_sets_each_parameter_once() {
        let client = json!({
            "authorizationEndpoint": "https://auth.test/authorize?prompt=consent&state=old&state=older",
            "clientId": "cid", "redirectUri": "http://localhost:9/cb", "resource": "https://mcp.test", "scope": "read write",
        });
        let url = authorization_url(client.as_object().unwrap(), "st", "ch").unwrap();
        assert_eq!(
            url,
            "https://auth.test/authorize?prompt=consent&state=st&response_type=code&client_id=cid&redirect_uri=http%3A%2F%2Flocalhost%3A9%2Fcb&code_challenge=ch&code_challenge_method=S256&resource=https%3A%2F%2Fmcp.test&scope=read+write"
        );
    }

    #[test]
    fn errors_are_clipped_and_the_page_escapes_them() {
        let long = "x".repeat(400);
        assert_eq!(js::length(&clip(&long)), 300);
        assert!(clip(&long).ends_with('…'));
        let page = callback_page(&Err("<b>no</b>".into()));
        assert!(page.contains("<h1>Sign-in did not complete</h1><p>&lt;b&gt;no&lt;/b&gt;</p>"));
        assert!(callback_page(&Ok("Docs & Co".into())).contains("<title>Docs &amp; Co is connected</title>"));
    }

    #[tokio::test]
    async fn a_client_is_the_users_id_a_reusable_registration_or_needs_one() {
        let discovery = Discovery {
            issuer: "https://auth.test".into(),
            authorization_endpoint: "https://auth.test/authorize".into(),
            token_endpoint: "https://auth.test/token".into(),
            registration_endpoint: None,
            resource: "https://mcp.test/mcp".into(),
            scope: Some("read".into()),
        };
        let given = oauth_client(&discovery, "http://localhost:9/cb", Some(" issued "), None, "Tracker").await.unwrap();
        assert_eq!(given["clientId"], "issued");
        assert_eq!(given["authMethod"], "none");
        assert_eq!(given["registered"], false);
        let previous = json!({ "issuer": "https://auth.test", "redirectUri": "http://localhost:9/cb", "registered": true, "clientId": "dyn", "authMethod": "none", "resource": "old" });
        let reused = oauth_client(&discovery, "http://localhost:9/cb", None, previous.as_object().cloned(), "Tracker").await.unwrap();
        assert_eq!((reused["clientId"].as_str(), reused["resource"].as_str()), (Some("dyn"), Some("https://mcp.test/mcp")));
        let needs = oauth_client(&discovery, "http://localhost:8/cb", None, previous.as_object().cloned(), "Tracker").await.unwrap_err();
        assert_eq!(
            needs,
            "Tracker does not offer dynamic client registration. Add the OAuth client id its provider issued to the server, then sign in."
        );
    }

    #[test]
    fn a_pkce_challenge_is_the_verifiers_sha256() {
        let (verifier, challenge) = pkce_pair();
        assert_eq!(verifier.len(), 43);
        assert_eq!(challenge, base64url(&Sha256::digest(verifier.as_bytes())));
    }
}
