//! How this plugin reaches GitHub: one request shape for the REST API, the
//! OAuth endpoints and downloads, behind [`Http`] so the tests answer for
//! GitHub; the REST request every client shares (`githubApiRequest`), and the
//! rules that keep a credential out of every message.

use std::sync::LazyLock;

use autopilot_contracts::js;
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Value};

pub const GITHUB_API_URL: &str = "https://api.github.com";
pub const API_VERSION: &str = "2022-11-28";

/// `GITHUB_REST_API`: the REST API the forge reads, `AUTOPILOT_GITHUB_API_URL` (a test's stub) or GitHub's.
pub fn rest_api() -> String {
    let configured = std::env::var("AUTOPILOT_GITHUB_API_URL").ok().map(|url| url.trim().to_string()).filter(|url| !url.is_empty());
    configured.unwrap_or_else(|| GITHUB_API_URL.to_string()).trim_end_matches('/').to_string()
}

/// One request to GitHub.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<String>,
}

impl Request {
    pub fn new(method: &'static str, url: impl Into<String>) -> Request {
        Request { method, url: url.into(), headers: Vec::new(), body: None }
    }

    /// Set a header (lower-case name), replacing one already set.
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Request {
        self.headers.retain(|(key, _)| *key != name);
        self.headers.push((name, value.into()));
        self
    }

    pub fn bearer(self, token: &str) -> Request {
        self.header("authorization", format!("Bearer {token}"))
    }

    /// A JSON body, with its content type.
    pub fn json(mut self, body: &Value) -> Request {
        self.body = Some(body.to_string());
        self.header("content-type", "application/json")
    }

    /// A form body (`URLSearchParams`), with its content type.
    pub fn form(mut self, values: &[(&str, &str)]) -> Request {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in values {
            form.append_pair(name, value);
        }
        self.body = Some(form.finish());
        self.header("content-type", "application/x-www-form-urlencoded")
    }

    /// The value of a header, by lower-case name.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| *key == name).map(|(_, value)| value.as_str())
    }

    /// The JSON body, or null.
    pub fn body_json(&self) -> Value {
        self.body.as_deref().and_then(|body| serde_json::from_str(body).ok()).unwrap_or(Value::Null)
    }
}

/// GitHub's answer: its status, body and headers (lower-case names).
#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

impl Reply {
    pub fn new(status: u16, body: impl Into<String>) -> Reply {
        Reply { status, body: body.into(), headers: Vec::new() }
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// `res.json().catch(() => ({}))`.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| json!({}))
    }

    /// `readPayload`: the body as JSON, `{}` when empty, `{ message }` when it is not JSON.
    pub fn payload(&self) -> Value {
        if self.body.is_empty() {
            return json!({});
        }
        serde_json::from_str(&self.body).unwrap_or_else(|_| json!({ "message": js::slice(&self.body, 0, 300) }))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// How requests reach GitHub; the tests answer for it.
pub trait Http: Sync {
    /// GitHub's reply, or why it could not be reached.
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>>;
}

pub struct LiveHttp;

impl Http for LiveHttp {
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|err| err.to_string())?;
            let mut builder = crate::http::client().request(method, &request.url);
            // GitHub refuses a request without a user agent; fetch sent its own.
            if request.header_value("user-agent").is_none() {
                builder = builder.header("user-agent", "autopilot");
            }
            for (name, value) in &request.headers {
                builder = builder.header(*name, value);
            }
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
            let response = builder.send().await.map_err(|err| format!("fetch failed: {err}"))?;
            let status = response.status().as_u16();
            let headers = response.headers().iter().filter_map(|(name, value)| Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))).collect();
            Ok(Reply { status, body: response.text().await.unwrap_or_default(), headers })
        })
    }
}

static SECRET_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:gh[pousr]_[A-Za-z0-9_]{8,}|github_pat_[A-Za-z0-9_]+|Bearer\s+[A-Za-z0-9._-]+)\b").unwrap());

/// `redactGithubSecrets`: never put a credential into a user-visible message,
/// even if GitHub (or a proxy in front of it) echoes one back.
pub fn redact_secrets(value: &str) -> String {
    SECRET_TOKEN.replace_all(value, "[redacted]").into_owned()
}

/// `AUTH_FAILURE_PATTERN`: words GitHub uses for a credential it no longer accepts.
pub static AUTH_FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)bad credentials|rejected the credential|\b401\b|unauthorized|token (?:has )?(?:expired|been revoked)|resource not accessible|insufficient (?:scope|permission)|saml|sso").unwrap()
});

/// `githubReauthorizationMessage`: a secret-free, actionable message for a rejected credential.
pub fn reauthorization_message(detail: Option<&str>) -> String {
    static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
    let clean = redact_secrets(js::trim(detail.unwrap_or_default()));
    let clean = js::slice(&SPACE.replace_all(&clean, " "), 0, 240);
    let reason = if clean.is_empty() { String::new() } else { format!(" ({clean})") };
    format!("GitHub rejected the saved credential{reason}. Reconnect GitHub to authorize this project again.")
}

/// A failure talking to GitHub; `auth` when only a reconnect (or refresh)
/// fixes it (`GithubAuthError`, `isGithubAuthError`).
#[derive(Debug, Clone, PartialEq)]
pub struct GithubError {
    pub message: String,
    pub auth: bool,
}

impl GithubError {
    pub fn new(message: impl Into<String>) -> GithubError {
        GithubError { message: message.into(), auth: false }
    }

    pub fn auth(message: impl Into<String>) -> GithubError {
        GithubError { message: message.into(), auth: true }
    }
}

impl std::fmt::Display for GithubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GithubError {}

pub const NO_CREDENTIAL: &str = "GitHub Issues has no credential: connect the project with GitHub OAuth, or set GITHUB_TOKEN.";

/// The reasons GitHub lists beside a validation failure's generic message.
fn error_reasons(payload: &Value) -> Vec<String> {
    payload
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| match entry {
            Value::String(text) => Some(text.clone()),
            other => other.get("message").and_then(Value::as_str).map(|text| js::trim(text).to_string()),
        })
        .filter(|reason| !reason.is_empty())
        .collect()
}

/// A token and the API it is for (`Pick<GithubConfig, "token" | "apiBaseUrl">`).
#[derive(Debug, Clone, PartialEq)]
pub struct Credential {
    pub token: String,
    pub api_base_url: String,
}

/// `githubApiRequest`: one authenticated request against the GitHub REST API,
/// GitHub's refusal named as a rate limit, a credential to reconnect, or the
/// reason it gave.
pub async fn api_request(http: &dyn Http, credential: &Credential, path: &str, method: &'static str, body: Option<&Value>) -> Result<Value, GithubError> {
    if credential.token.is_empty() {
        return Err(GithubError::new(NO_CREDENTIAL));
    }
    let base = credential.api_base_url.trim_end_matches('/');
    let mut request = Request::new(method, format!("{base}{path}")).header("accept", "application/vnd.github+json").header("x-github-api-version", API_VERSION).bearer(&credential.token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let reply = http.send(request).await.map_err(|err| GithubError::new(format!("Could not reach GitHub: {err}")))?;
    let payload = reply.payload();
    if reply.ok() {
        return Ok(payload);
    }
    let reasons = error_reasons(&payload);
    let message = payload.get("message").and_then(Value::as_str).filter(|message| !message.is_empty()).map_or_else(|| format!("HTTP {}", reply.status), str::to_string);
    // A validation failure (name taken, plan limit) names its reason in `errors`, not in `message`.
    let detail = if reasons.is_empty() { message } else { format!("{message} ({})", reasons.join("; ")) };
    if (reply.status == 403 || reply.status == 429) && reply.header("x-ratelimit-remaining") == Some("0") {
        let when = reply.header("x-ratelimit-reset").map_or_else(|| "later".to_string(), |reset| js::iso_from_ms(js::parse_int(reset) * 1000.0));
        return Err(GithubError::new(format!("GitHub API rate limit reached; retry after {when}")));
    }
    // A rejected credential, a revoked authorization or a missing scope is not a sync bug:
    // only the project owner can repair it by reconnecting.
    let scope_hint = reply.header("x-accepted-oauth-scopes").is_some_and(|hint| !hint.is_empty());
    if reply.status == 401 || (reply.status == 403 && (scope_hint || AUTH_FAILURE.is_match(&detail))) {
        return Err(GithubError::auth(reauthorization_message(Some(&detail))));
    }
    Err(GithubError::new(format!("GitHub rejected the request: {}", redact_secrets(&detail))))
}
